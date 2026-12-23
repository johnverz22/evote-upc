//! Published results as the public sees them (`docs/implementation-tasks.md`
//! M7.5, M7 decision 13).
//!
//! Everything here is built from [`store::PublishedResult`], which only
//! exists for a tally the operator has published. Nothing in this file reads
//! a tally that is unpublished, and nothing holds a ballot, a voter or a key:
//! only candidate names, counts and the winner. The same value feeds the
//! `result` block of the live state, the venue display and `/results`.

use axum::{
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use election_core::domain::NomineeId;
use election_core::rules::{Stage2Decision, Stage2Tally};
use election_core::session::Stage;
use maud::{Markup, html};
use store::{PublishedResult, TallyOverviewRow};

use crate::publish::parse_counts;
use crate::{AppState, escape_html, operator_error_response, ui, web};

/// One published position session, ready to show.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicResult {
    /// The position session; the display reloads when this changes.
    pub session_id: i64,
    pub position_id: i64,
    pub election: String,
    pub title: String,
    pub stage: Stage,
    /// Candidate name and votes, most votes first, ties in nominee id order.
    pub rows: Vec<(String, u64)>,
    pub abstain: u64,
    pub invalid: u64,
    /// Private operator context; never serialized into public state or markup.
    pub registered: Option<u64>,
    /// The winner this session decided, if any.
    pub winner: Option<String>,
    /// The election's stage names, for the label shown with the stage number.
    pub stage_names: election_core::setup::StageNames,
}

impl PublicResult {
    /// Builds the public view of a published tally. `None` when the stored
    /// counts cannot be read: a result that cannot be shown whole is not shown.
    #[must_use]
    pub fn from_published(published: &PublishedResult) -> Option<Self> {
        let counts = parse_counts(&published.counts_json).ok()?;
        let mut rows: Vec<(String, u64)> = Vec::new();
        for (id, name) in &published.nominees {
            let Ok(id) = u64::try_from(*id) else {
                continue;
            };
            // A stage 2 tally lists only the approved candidates.
            if let Some(votes) = counts.votes.get(&NomineeId(id)) {
                rows.push((name.clone(), *votes));
            }
        }
        // Stable: equal votes keep nominee id order.
        rows.sort_by_key(|row| std::cmp::Reverse(row.1));
        Some(Self {
            session_id: published.session_id,
            position_id: published.position_id,
            election: published.election_name.clone(),
            title: published.position_title.clone(),
            stage: published.stage,
            rows,
            abstain: counts.abstain,
            invalid: counts.invalid,
            registered: None,
            winner: published.winner.as_ref().map(|(_, name, _)| name.clone()),
            stage_names: election_core::setup::StageNames::defaults(),
        })
    }

    /// The same result with the election's own stage names.
    #[must_use]
    pub fn with_stage_names(mut self, stage_names: election_core::setup::StageNames) -> Self {
        self.stage_names = stage_names;
        self
    }

    /// This result's stage with its name, for example "Stage 1: Nomination".
    fn stage_label(&self) -> String {
        self.stage_names.label_for(self.stage)
    }

    fn stage_number(&self) -> u8 {
        match self.stage {
            Stage::One => 1,
            Stage::Two => 2,
        }
    }

    /// What happened at this stage, in words.
    fn outcome_text(&self) -> String {
        match (&self.winner, self.stage) {
            (Some(name), _) => format!("Elected: {name}"),
            (None, Stage::One) => format!(
                "No candidate reached two thirds. The top three go to {}.",
                self.stage_names.label_for(Stage::Two)
            ),
            (None, Stage::Two) => "No winner is recorded for this stage.".to_owned(),
        }
    }
}

/// Reads every published tally as a public result, oldest first. A tally
/// whose counts cannot be read is left out.
///
/// # Errors
///
/// Fails if the database cannot be read.
pub async fn load_all(store: &store::Store) -> Result<Vec<PublicResult>, store::StoreError> {
    let published = store.published_results().await?;
    let mut names: std::collections::BTreeMap<i64, election_core::setup::StageNames> =
        std::collections::BTreeMap::new();
    let mut results = Vec::with_capacity(published.len());
    for item in &published {
        let Some(result) = PublicResult::from_published(item) else {
            continue;
        };
        let stage_names = match names.entry(item.election_id) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.get().clone(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let found = store
                    .stage_names(item.election_id)
                    .await?
                    .unwrap_or_default();
                entry.insert(found).clone()
            }
        };
        results.push(result.with_stage_names(stage_names));
    }
    Ok(results)
}

fn json_string(text: &str) -> String {
    crate::live::json_string(text)
}

/// The `result` block of the public state: an exact allow-list of keys.
#[must_use]
pub fn result_json(result: &PublicResult) -> String {
    let winner = result
        .winner
        .as_deref()
        .map_or_else(|| "null".to_owned(), json_string);
    let rows = result
        .rows
        .iter()
        .map(|(name, votes)| format!("{{\"name\":{},\"votes\":{votes}}}", json_string(name)))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"id\":{},\"position_title\":{},\"stage\":{},\"stage_label\":{},\"winner\":{winner},\
         \"candidates\":[{rows}],\"abstain\":{},\"invalid\":{}}}",
        result.session_id,
        json_string(&result.title),
        result.stage_number(),
        json_string(&result.stage_label()),
        result.abstain,
        result.invalid,
    )
}

/// One published result as HTML. Every value is escaped; there is no script.
#[must_use]
pub fn result_html(result: &PublicResult) -> String {
    let total = result.rows.iter().map(|(_, n)| n).sum::<u64>() + result.abstain + result.invalid;
    let max = total.max(1);
    let mut out = format!(
        "<article class=\"result\"><p class=\"eyebrow\">{}</p><h2>{}</h2>",
        escape_html(&result.stage_label()),
        escape_html(&result.title),
    );
    if let Some(winner) = &result.winner {
        out.push_str(&format!(
            "<p class=\"result-winner\"><span>Elected</span><strong>{}</strong></p>",
            escape_html(winner)
        ));
    } else {
        out.push_str(&format!(
            "<p class=\"result-outcome\">{}</p>",
            escape_html(&result.outcome_text())
        ));
    }
    out.push_str("<ul class=\"result-counts\">");
    let zero_count = result.rows.iter().filter(|(_, votes)| *votes == 0).count();
    for (name, votes) in result.rows.iter().filter(|(_, votes)| *votes > 0) {
        out.push_str(&format!("<li><div><strong>{}</strong><span>{votes}</span></div><meter min=\"0\" max=\"{max}\" value=\"{votes}\">{votes} of {max}</meter></li>", escape_html(name)));
    }
    if zero_count > 0 {
        out.push_str(&format!(
            "<li><details><summary>{zero_count} other nominees · 0 votes</summary><ul>"
        ));
        for (name, _) in result.rows.iter().filter(|(_, votes)| *votes == 0) {
            out.push_str(&format!("<li>{}</li>", escape_html(name)));
        }
        out.push_str("</ul></details></li>");
    }
    out.push_str(&format!(
        "</ul><p class=\"result-meta\">Abstained {} · Invalid {} · Ballots {total}</p>",
        result.abstain, result.invalid,
    ));
    if let Some(registered) = result.registered.filter(|_| result.stage == Stage::One) {
        let needed = registered.saturating_mul(2).div_ceil(3);
        out.push_str(&format!(
            "<p class=\"result-meta\">Needed: {needed} of {registered} registered voters</p>"
        ));
    }
    out.push_str(&format!(
        "\
         <p><a href=\"/results/{}/ballots\">Published ballot list</a> · \
         <a href=\"/results/{}/check\">Check a receipt</a></p></article>",
        result.session_id, result.session_id,
    ));
    out
}

/// `GET /results`: every published result, oldest first. Public and read-only.
pub(crate) async fn results_page(State(state): State<AppState>) -> Response {
    let body = match load_all(&state.store).await {
        Ok(results) if results.is_empty() => {
            "<p>No results have been published yet.</p>".to_owned()
        }
        Ok(results) => format!(
            "<div class=\"result-list\">{}</div>",
            results.iter().map(result_html).collect::<String>()
        ),
        Err(error) => {
            tracing::warn!(%error, "cannot read the published results");
            "<p>The results cannot be shown right now.</p>".to_owned()
        }
    };
    let mut response = web::page(
        "Results",
        &format!("<link rel=\"stylesheet\" href=\"/assets/display.css\"><h1>Results</h1>{body}"),
    )
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn not_found_page() -> Response {
    (
        StatusCode::NOT_FOUND,
        web::page("Not found", "<h1>Not found</h1>"),
    )
        .into_response()
}

/// `GET /results/{session_id}/ballots`: the published inclusion-hash list of
/// one session (M7.5-B). Public, read-only, hashes only: no ballot, no voter.
pub(crate) async fn published_ballots_page(
    State(state): State<AppState>,
    Path(session_id): Path<i64>,
) -> Response {
    match state.store.published_ballots(session_id).await {
        Ok(Some(list)) => {
            let root = election_core::merkle::to_hex(&list.root);
            let mut rows = String::new();
            for hash in &list.hashes {
                rows.push_str(&format!(
                    "<tr><td><code>{}</code></td></tr>",
                    election_core::merkle::to_hex(hash)
                ));
            }
            no_store(
                web::page(
                    "Published ballot list",
                    &format!(
                        "<h1>Published ballot list</h1>\
                         <p>Session {session_id}: {} ballots.</p>\
                         <p>These are SHA-256 hashes of each ballot's inclusion code (raw codes are never stored). \
                         To check your own receipt by eye, use the <a href=\"/results\">receipt checker on the Results page</a>.</p>\
                         <p>Merkle root: <code>{root}</code></p>\
                         <table><thead><tr><th>Inclusion hash</th></tr></thead>\
                         <tbody>{rows}</tbody></table>\
                         <p><a href=\"/results\">All results</a> | \
                         <a href=\"/results/{session_id}/ballots.txt\">Plain text</a></p>",
                        list.count
                    ),
                )
                .into_response(),
            )
        }
        Ok(None) => not_found_page(),
        Err(error) => {
            tracing::warn!(%error, "cannot read the published ballot list");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                web::page(
                    "Unavailable",
                    "<h1>The ballot list cannot be shown right now.</h1>",
                ),
            )
                .into_response()
        }
    }
}

/// `GET /results/{session_id}/ballots.txt`: the same list as plain text, one
/// hash per line, with the root and the count on the first two lines.
pub(crate) async fn published_ballots_text(
    State(state): State<AppState>,
    Path(session_id): Path<i64>,
) -> Response {
    match state.store.published_ballots(session_id).await {
        Ok(Some(list)) => {
            let mut out = format!(
                "{}\n{}\n",
                election_core::merkle::to_hex(&list.root),
                list.count
            );
            for hash in &list.hashes {
                out.push_str(&election_core::merkle::to_hex(hash));
                out.push('\n');
            }
            no_store(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], out).into_response())
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "not found\n",
        )
            .into_response(),
        Err(error) => {
            tracing::warn!(%error, "cannot read the published ballot list");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// The status word of one overview row: words, never colour alone.
fn status_word(row: &TallyOverviewRow) -> &'static str {
    if row.voided {
        "voided"
    } else if !row.closed {
        "open"
    } else if row.published {
        "published"
    } else if row.tallied {
        "tallied"
    } else {
        "closed"
    }
}

/// Whether a tallied, unpublished stage 2 session still needs its first-place
/// tie decided. Reads only; a session whose counts cannot be read has no
/// decidable tie to link to.
async fn stage2_tie_pending(state: &AppState, row: &TallyOverviewRow) -> bool {
    if row.stage != Stage::Two || !row.tallied || row.published {
        return false;
    }
    let (Ok(Some(tally)), Ok(Some(approved)), Ok(facts)) = (
        state.store.stored_tally(row.session_id).await,
        state.store.stage2_candidates(row.position_id).await,
        state.store.session_facts(row.session_id).await,
    ) else {
        return false;
    };
    let (Some(registered), Ok(counts)) = (facts.registered_count, parse_counts(&tally.counts_json))
    else {
        return false;
    };
    let ids: Vec<NomineeId> = approved
        .iter()
        .filter_map(|id| u64::try_from(*id).ok().map(NomineeId))
        .collect();
    let Ok(tally) = Stage2Tally::new(
        registered,
        ids,
        counts.votes,
        counts.abstain,
        counts.invalid,
    ) else {
        return false;
    };
    matches!(tally.decision(), Stage2Decision::Tie(_))
        && state
            .store
            .tie_decision(row.session_id)
            .await
            .is_ok_and(|d| d.is_none())
}

/// The next step for one session, as a link. `position_state` is the state of
/// the row's position, used for the top-3 review link after a publish.
fn next_link(
    election_id: i64,
    row: &TallyOverviewRow,
    position_state: &str,
    tie_pending: bool,
) -> Markup {
    let base = format!(
        "/operator/elections/{election_id}/sessions/{}",
        row.session_id
    );
    if row.voided || !row.closed {
        return html! { "\u{2014}" };
    }
    if !row.tallied {
        return html! { a href={ (base) "/reconciliation" } { "Reconciliation" } };
    }
    if !row.published {
        return if tie_pending {
            html! { a href={ (base) "/tie" } { "Tie decision" } }
        } else {
            html! { a href={ (base) "/tally" } { "Tally" } }
        };
    }
    if position_state == "top3_review" {
        html! { a href={ (base) "/top3" } { "Top-3 review" } }
    } else {
        html! { "\u{2014}" }
    }
}

/// `GET /operator/elections/{id}/results`: every session of the election with
/// its tally status and the next step (M7.5-A). Status words, not colours.
/// Operator session required; 404 for an unknown election.
pub(crate) async fn results_overview(
    State(state): State<AppState>,
    Path(election_id): Path<i64>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/console");
    let election = match state.store.elections().await {
        Ok(elections) => elections.into_iter().find(|e| e.id == election_id),
        Err(error) => return operator_error_response(error, &back),
    };
    let Some(election) = election else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let rows = match state.store.tally_overview(election_id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, &back),
    };
    let positions = match state.store.positions(election_id).await {
        Ok(positions) => positions,
        Err(error) => return operator_error_response(error, &back),
    };
    let names = match state.store.stage_names(election_id).await {
        Ok(names) => names.unwrap_or_default(),
        Err(error) => return operator_error_response(error, &back),
    };
    let published_cards = match load_all(&state.store).await {
        Ok(results) => results
            .into_iter()
            .filter_map(|mut result| {
                let position = positions.iter().find(|p| p.id == result.position_id)?;
                result.registered = position
                    .registered_count
                    .and_then(|r| u64::try_from(r).ok());
                Some(result)
            })
            .map(|result| result_html(&result))
            .collect::<String>(),
        Err(error) => {
            tracing::warn!(%error, "cannot load operator result cards");
            String::new()
        }
    };
    let state_of = |position_id: i64| {
        positions
            .iter()
            .find(|p| p.id == position_id)
            .map_or("", |p| p.state.as_str())
    };
    let mut table_rows = Vec::with_capacity(rows.len());
    for row in &rows {
        let tie_pending = stage2_tie_pending(&state, row).await;
        table_rows.push(vec![
            html! { (row.position_title) },
            html! { (names.label_for(row.stage)) },
            html! { (status_word(row)) },
            next_link(election_id, row, state_of(row.position_id), tie_pending),
        ]);
    }
    let body = html! {
        @if !published_cards.is_empty() {
            div.result-list { (maud::PreEscaped(published_cards)) }
        }
        (ui::card(
        None,
        ui::data_table(
            &["Position", "Stage", "Status", "Next"],
            &table_rows,
            "No sessions yet.",
        ),
        ))
    };
    let mut shell = ui::Shell::for_election("Results", &election, ui::Tab::Results);
    let print = format!("/operator/elections/{election_id}/print");
    shell.actions = Some(html! {
        (ui::link_button("Print results", &print))
        " "
        (ui::link_button("Back to the console", &back))
    });
    ui::operator_shell(shell, body).into_response()
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use election_core::session::Stage;
    use store::{
        ElectionScope, PositionInput, PublishDecision, PublishedResult, SpoolState, TallyWrite,
    };
    use tower::ServiceExt;

    use super::{PublicResult, result_html, result_json};
    use crate::console::tests::{Fixture, fixture};

    fn published(counts: &str, stage: Stage) -> PublishedResult {
        PublishedResult {
            session_id: 7,
            position_id: 3,
            election_id: 1,
            election_name: "Test".to_owned(),
            position_title: "President".to_owned(),
            stage,
            counts_json: counts.to_owned(),
            merkle_root: "ab".repeat(32),
            published_at: "2026-12-07T01:00:00.000Z".to_owned(),
            nominees: vec![
                (1, "Ana".to_owned()),
                (2, "Ben".to_owned()),
                (3, "Cy".to_owned()),
            ],
            winner: None,
        }
    }

    #[test]
    fn rows_are_most_votes_first_with_ties_in_nominee_order() {
        let mut p = published(r#"{"1":2,"2":5,"3":2,"abstain":1,"invalid":4}"#, Stage::One);
        p.winner = Some((2, "Ben".to_owned(), "stage1_two_thirds".to_owned()));
        let r = PublicResult::from_published(&p).unwrap();
        assert_eq!(
            r.rows,
            vec![
                ("Ben".to_owned(), 5),
                ("Ana".to_owned(), 2),
                ("Cy".to_owned(), 2)
            ]
        );
        assert_eq!((r.abstain, r.invalid), (1, 4));
        assert_eq!(r.winner.as_deref(), Some("Ben"));
    }

    #[test]
    fn a_stage_two_result_lists_only_the_counted_candidates() {
        let p = published(r#"{"1":3,"3":4,"abstain":0,"invalid":0}"#, Stage::Two);
        let r = PublicResult::from_published(&p).unwrap();
        assert_eq!(r.rows, vec![("Cy".to_owned(), 4), ("Ana".to_owned(), 3)]);
    }

    #[test]
    fn counts_that_cannot_be_read_are_not_shown() {
        for bad in ["not json", "[1]", r#"{"1":"x"}"#, r#"{"x":1}"#] {
            assert!(PublicResult::from_published(&published(bad, Stage::One)).is_none());
        }
    }

    #[test]
    fn the_result_block_is_an_exact_allow_list_and_html_is_escaped() {
        let mut p = published(r#"{"1":2,"2":1,"abstain":0,"invalid":0}"#, Stage::One);
        p.nominees[0].1 = "A\"<b>".to_owned();
        p.winner = Some((1, "A\"<b>".to_owned(), "stage1_two_thirds".to_owned()));
        let r = PublicResult::from_published(&p).unwrap();
        assert_eq!(
            result_json(&r),
            "{\"id\":7,\"position_title\":\"President\",\"stage\":1,\"stage_label\":\"Stage 1: Nomination\",\
             \"winner\":\"A\\\"<b>\",\"candidates\":[{\"name\":\"A\\\"<b>\",\"votes\":2},\
             {\"name\":\"Ben\",\"votes\":1}],\"abstain\":0,\"invalid\":0}"
        );
        let html = result_html(&r);
        assert!(!html.contains("<b>"));
        assert!(html.contains("A&quot;&lt;b&gt;"));
        assert!(html.contains("<span>Elected</span>"));
    }

    #[test]
    fn a_stage_one_result_without_a_winner_says_the_top_three_go_on() {
        let r = PublicResult::from_published(&published(
            r#"{"1":1,"2":1,"3":0,"abstain":0,"invalid":0}"#,
            Stage::One,
        ))
        .unwrap();
        let html = result_html(&r);
        assert!(html.contains("go to Stage 2: Election"));
        assert!(html.contains("<details>"));
        assert!(html.contains("other nominees · 0 votes"));
        assert_eq!(result_json(&r).matches("\"winner\":null").count(), 1);
    }

    // ---- through the router ------------------------------------------------

    async fn public_get(f: &Fixture, uri: &str) -> (StatusCode, String, Option<String>) {
        // No cookie: these pages are public.
        let response = f
            .app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let cache = response
            .headers()
            .get(header::CACHE_CONTROL)
            .map(|v| v.to_str().unwrap().to_owned());
        let body = axum::body::to_bytes(response.into_body(), 1024 * 256)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned(), cache)
    }

    /// A closed, tallied (not yet published) first position. Returns the
    /// session and the nominee names in id order.
    async fn tallied(f: &Fixture) -> (i64, Vec<(i64, String)>) {
        f.pass_gate().await;
        let started = f
            .controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        f.controller.close_now(started.session_id).await.unwrap();
        f.controller.tick().await.unwrap();
        let nominees: Vec<(i64, String)> = f
            .store
            .nominees(f.positions[0])
            .await
            .unwrap()
            .into_iter()
            .map(|n| (n.id, n.display_name))
            .collect();
        let counts = format!(
            "{{\"{}\":3,\"{}\":1,\"abstain\":0,\"invalid\":0}}",
            nominees[0].0, nominees[1].0
        );
        f.store
            .record_tally(
                started.session_id,
                TallyWrite {
                    counts_json: counts,
                    votes_total: 4,
                    abstain: 0,
                    invalid: 0,
                    merkle_root: "ab".repeat(32),
                    signature: vec![7_u8; 64],
                    package: b"{}".to_vec(),
                },
            )
            .await
            .unwrap();
        (started.session_id, nominees)
    }

    #[tokio::test]
    async fn nothing_is_public_before_publish() {
        let f = fixture(true).await;
        let (_, nominees) = tallied(&f).await;
        f.controller.refresh_result().await.unwrap();
        let (status, results, cache) = public_get(&f, "/results").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert!(results.contains("No results have been published yet"));
        let (_, state, _) = public_get(&f, "/session/state").await;
        assert!(state.contains("\"result\":null"), "{state}");
        let (_, display, _) = public_get(&f, "/display").await;
        for (_, name) in &nominees {
            assert!(!results.contains(name.as_str()));
            assert!(!state.contains(name.as_str()));
            assert!(!display.contains(name.as_str()));
        }
    }

    #[tokio::test]
    async fn a_published_result_appears_on_results_state_and_display() {
        let f = fixture(true).await;
        let (session, nominees) = tallied(&f).await;
        let version_before = f.controller.live_snapshot().state.version;
        f.store
            .publish_session(
                session,
                "counts match the printed report",
                PublishDecision::Elected {
                    nominee_id: nominees[0].0,
                    reason: "stage1_two_thirds",
                },
                SpoolState::EMPTY,
            )
            .await
            .unwrap();
        // Published in the store, but the public state has not been told yet.
        assert!(
            public_get(&f, "/session/state")
                .await
                .1
                .contains("\"result\":null")
        );
        f.controller.refresh_result().await.unwrap();
        assert!(f.controller.live_snapshot().state.version > version_before);

        let (_, results, _) = public_get(&f, "/results").await;
        assert!(results.contains(&nominees[0].1));
        assert!(results.contains("<span>Elected</span>"));
        assert!(results.contains("<span>3</span>"));

        // The position just closed is the one whose result is shown.
        let (_, state, _) = public_get(&f, "/session/state").await;
        assert!(
            state.contains(&format!("\"result\":{{\"id\":{session},")),
            "{state}"
        );
        assert!(state.contains(&format!(
            "\"winner\":{}",
            crate::live::json_string(&nominees[0].1)
        )));
        let (_, display, cache) = public_get(&f, "/display").await;
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert!(display.contains(&format!("data-result-id=\"{session}\"")));
        assert!(display.contains(&nominees[0].1));
        // Still only display facts: no R, turnout or registered count.
        assert!(!display.contains("registered_count"));
        assert!(!display.contains("turnout"));
        assert!(!state.contains("registered_count"));
    }

    #[tokio::test]
    async fn a_running_session_hides_the_earlier_result() {
        let f = fixture(true).await;
        let (session, nominees) = tallied(&f).await;
        f.store
            .publish_session(
                session,
                "ok",
                PublishDecision::Elected {
                    nominee_id: nominees[0].0,
                    reason: "stage1_two_thirds",
                },
                SpoolState::EMPTY,
            )
            .await
            .unwrap();
        f.controller.refresh_result().await.unwrap();
        // The next position starts: the display and the state show no result.
        f.controller
            .start(f.positions[1], Stage::One, 60)
            .await
            .unwrap();
        let (_, state, _) = public_get(&f, "/session/state").await;
        assert!(state.contains("\"result\":null"), "{state}");
        let (_, display, _) = public_get(&f, "/display").await;
        assert!(display.contains("data-result-id=\"\""));
        assert!(!display.contains(&nominees[0].1));
        // The full list on /results stays.
        assert!(public_get(&f, "/results").await.1.contains(&nominees[0].1));
    }

    // ---- M7.5-A: the operator results overview ------------------------------

    async fn overview_get(f: &Fixture, uri: &str) -> (StatusCode, String) {
        let response = f
            .app
            .clone()
            .oneshot(
                Request::get(uri)
                    .header(header::COOKIE, &f.cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1024 * 256)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    fn overview_uri(f: &Fixture) -> String {
        format!("/operator/elections/{}/results", f.election)
    }

    #[tokio::test]
    async fn the_overview_needs_the_operator_session() {
        let f = fixture(true).await;
        let response = f
            .app
            .clone()
            .oneshot(Request::get(overview_uri(&f)).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let (status, _) = overview_get(&f, "/operator/elections/999/results").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_overview_lists_one_row_per_session_with_the_next_step() {
        let f = fixture(true).await;
        let (status, body) = overview_get(&f, &overview_uri(&f)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("No sessions yet."));

        // A closed session links to its reconciliation page.
        f.pass_gate().await;
        let started = f
            .controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        let session = started.session_id;
        f.controller.close_now(session).await.unwrap();
        f.controller.tick().await.unwrap();
        let (status, body) = overview_get(&f, &overview_uri(&f)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Position 0"));
        assert!(body.contains(">closed</td>"));
        assert!(body.contains(&format!(
            "href=\"/operator/elections/{}/sessions/{session}/reconciliation\"",
            f.election
        )));

        // Tallied but not published: the tally page holds the publish form.
        let nominees: Vec<(i64, String)> = f
            .store
            .nominees(f.positions[0])
            .await
            .unwrap()
            .into_iter()
            .map(|n| (n.id, n.display_name))
            .collect();
        f.store
            .record_tally(
                session,
                TallyWrite {
                    counts_json: format!(
                        "{{\"{}\":3,\"{}\":1,\"abstain\":0,\"invalid\":0}}",
                        nominees[0].0, nominees[1].0
                    ),
                    votes_total: 4,
                    abstain: 0,
                    invalid: 0,
                    merkle_root: "ab".repeat(32),
                    signature: vec![7_u8; 64],
                    package: b"{}".to_vec(),
                },
            )
            .await
            .unwrap();
        let (_, body) = overview_get(&f, &overview_uri(&f)).await;
        assert!(body.contains(">tallied</td>"));
        assert!(body.contains(&format!(
            "href=\"/operator/elections/{}/sessions/{session}/tally\"",
            f.election
        )));

        // Published to top-3 review: the next step is the top-3 page.
        f.store
            .publish_session(
                session,
                "counts match",
                PublishDecision::Top3Review,
                SpoolState::EMPTY,
            )
            .await
            .unwrap();
        let (_, body) = overview_get(&f, &overview_uri(&f)).await;
        assert!(body.contains(">published</td>"));
        assert!(body.contains(&format!(
            "href=\"/operator/elections/{}/sessions/{session}/top3\"",
            f.election
        )));
        // One row only: the other positions never started.
        assert_eq!(body.matches("/sessions/").count(), 1);
    }

    #[tokio::test]
    async fn another_elections_session_never_appears() {
        let f = fixture(true).await;
        f.pass_gate().await;
        let started = f
            .controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        f.controller.close_now(started.session_id).await.unwrap();
        f.controller.tick().await.unwrap();
        // Only one election can be live: close the first before opening the next.
        f.store.close_election(f.election, "done").await.unwrap();

        // A second, open election with its own closed session.
        let store = &f.store;
        let election2 = store
            .create_election("Other", "2026-12-07", ElectionScope::National)
            .await
            .unwrap();
        store.start_registration(election2).await.unwrap();
        let position2 = store
            .create_position(
                election2,
                PositionInput {
                    title: "Other position".into(),
                    scope: ElectionScope::National,
                    min_license_rank: None,
                    min_age: None,
                    max_age: None,
                    sex_rule: "any".into(),
                    s1_seconds: 60,
                    s2_seconds: 60,
                },
            )
            .await
            .unwrap();
        store
            .add_outside_nominee(position2, "N1", None, "invited")
            .await
            .unwrap();
        store
            .add_outside_nominee(position2, "N2", None, "invited")
            .await
            .unwrap();
        store.mark_position_ready(position2).await.unwrap();
        store
            .add_roll_voter(
                election2,
                roll::Voter {
                    first_name: "Bo".into(),
                    middle_name: None,
                    last_name: "Example".into(),
                    license_number: "L-2".into(),
                    birth_date: "1991-01-01".into(),
                    sex: "M".into(),
                    district: "North".into(),
                    section: "Alpha".into(),
                    license_level: None,
                },
            )
            .await
            .unwrap();
        store
            .import_election_public_key(election2, &[9; 32])
            .await
            .unwrap();
        crate::test_fixtures::enroll_unenrolled(store, election2).await;
        store.open_election(election2, "start").await.unwrap();
        let other = store
            .start_session(position2, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        store
            .close_session(other, store::CloseTrigger::Operator)
            .await
            .unwrap();

        let (status, body) = overview_get(&f, &overview_uri(&f)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(&format!("/sessions/{}/reconciliation", started.session_id)));
        assert!(!body.contains(&format!("/sessions/{other}/")));
        assert!(!body.contains("Other position"));

        let (status, body) =
            overview_get(&f, &format!("/operator/elections/{election2}/results")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Other position"));
        assert!(!body.contains(&format!("/sessions/{}/", started.session_id)));
    }

    // ---- M7.5-B: the published ballot list -----------------------------------

    use election_core::ballot::Choice;

    use crate::test_fixtures::closed_voted_session;

    #[tokio::test]
    async fn the_ballot_list_is_public_only_after_publish() {
        let voted =
            closed_voted_session(&[Choice::Nominee(1), Choice::Nominee(1), Choice::Abstain]).await;
        let session = voted.session_id;
        let uri = format!("/results/{session}/ballots");
        let txt = format!("/results/{session}/ballots.txt");

        // Before publish and for unknown sessions: 404, nothing revealed.
        for u in [
            &uri,
            &txt,
            "/results/999/ballots",
            "/results/999/ballots.txt",
        ] {
            let response = voted.get_public(u).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{u}");
        }

        // Tally through the loopback route, then publish.
        let (cookies, csrf) = voted.operator_login().await;
        let tally_uri = format!(
            "/operator/elections/{}/sessions/{}/tally",
            voted.election, session
        );
        let response = voted
            .app
            .clone()
            .oneshot(
                Request::post(&tally_uri)
                    .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                        [127, 0, 0, 1],
                        50_000,
                    ))))
                    .header(header::COOKIE, &cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf}&passphrase=test-invented-passphrase"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);

        let response = voted.get_public(&uri).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);

        let list = voted
            .store
            .published_ballots(session)
            .await
            .unwrap()
            .unwrap();
        let root = election_core::merkle::to_hex(&list.root);
        assert!(body.contains(&root), "the Merkle root is shown");
        assert!(body.contains(&format!("{} ballots", list.count)));
        for hash in &list.hashes {
            assert!(body.contains(&election_core::merkle::to_hex(hash)));
        }
        // No sealed payload ever appears, not even as hex.
        for ballot in voted.store.ballots_sorted(session).await.unwrap() {
            let hex = hex::encode(&ballot.sealed_payload);
            assert!(!body.contains(&hex));
        }

        // The text form: root, count, then one hash per line.
        let response = voted.get_public(&txt).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );
        let text = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&text);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), list.count as usize + 2);
        assert_eq!(lines[0], root);
        assert_eq!(lines[1], list.count.to_string());
        for (line, hash) in lines[2..].iter().zip(&list.hashes) {
            assert_eq!(*line, election_core::merkle::to_hex(hash));
        }

        // /results links the published session to its list.
        let response = voted.get_public("/results").await;
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 256)
            .await
            .unwrap();
        let page = String::from_utf8_lossy(&bytes);
        assert!(page.contains(&format!("/results/{session}/ballots")));
    }
}
