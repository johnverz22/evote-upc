//! Published results as the public sees them (`docs/implementation-tasks.md`
//! M7.5, M7 decision 13).
//!
//! Everything here is built from [`store::PublishedResult`], which only
//! exists for a tally the operator has published. Nothing in this file reads
//! a tally that is unpublished, and nothing holds a ballot, a voter or a key:
//! only candidate names, counts and the winner. The same value feeds the
//! `result` block of the live state, the venue display and `/results`.

use axum::{
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use election_core::domain::NomineeId;
use election_core::session::Stage;
use store::PublishedResult;

use crate::publish::parse_counts;
use crate::{AppState, escape_html, web};

/// One published position session, ready to show.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicResult {
    /// The position session; the display reloads when this changes.
    pub session_id: i64,
    pub position_id: i64,
    pub election: String,
    pub title: String,
    pub department: String,
    pub stage: Stage,
    /// Candidate name and votes, most votes first, ties in nominee id order.
    pub rows: Vec<(String, u64)>,
    pub abstain: u64,
    pub invalid: u64,
    /// The winner this session decided, if any.
    pub winner: Option<String>,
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
            department: published.department.clone(),
            stage: published.stage,
            rows,
            abstain: counts.abstain,
            invalid: counts.invalid,
            winner: published.winner.as_ref().map(|(_, name, _)| name.clone()),
        })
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
            (None, Stage::One) => {
                "No candidate reached two thirds. The top three go to stage 2.".to_owned()
            }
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
    Ok(store
        .published_results()
        .await?
        .iter()
        .filter_map(PublicResult::from_published)
        .collect())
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
        "{{\"id\":{},\"position_title\":{},\"department\":{},\"stage\":{},\"winner\":{winner},\
         \"candidates\":[{rows}],\"abstain\":{},\"invalid\":{}}}",
        result.session_id,
        json_string(&result.title),
        json_string(&result.department),
        result.stage_number(),
        result.abstain,
        result.invalid,
    )
}

/// One published result as HTML. Every value is escaped; there is no script.
#[must_use]
pub fn result_html(result: &PublicResult) -> String {
    let mut out = format!(
        "<article class=\"result\"><h2>{} ({})</h2><p>Stage {}</p><table class=\"result-table\">\
         <thead><tr><th>Candidate</th><th>Votes</th></tr></thead><tbody>",
        escape_html(&result.title),
        escape_html(&result.department),
        result.stage_number(),
    );
    for (name, votes) in &result.rows {
        out.push_str(&format!(
            "<tr><td>{}</td><td>{votes}</td></tr>",
            escape_html(name)
        ));
    }
    out.push_str(&format!(
        "<tr><td>Abstained</td><td>{}</td></tr><tr><td>Invalid ballots</td><td>{}</td></tr>\
         </tbody></table><p class=\"result-outcome\">{}</p></article>",
        result.abstain,
        result.invalid,
        escape_html(&result.outcome_text()),
    ));
    out
}

/// `GET /results`: every published result, oldest first. Public and read-only.
pub(crate) async fn results_page(State(state): State<AppState>) -> Response {
    let body = match load_all(&state.store).await {
        Ok(results) if results.is_empty() => {
            "<p>No results have been published yet.</p>".to_owned()
        }
        Ok(results) => results.iter().map(result_html).collect::<String>(),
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

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use election_core::session::Stage;
    use store::{PublishDecision, PublishedResult, SpoolState, TallyWrite};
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
            department: "Board".to_owned(),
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
            "{\"id\":7,\"position_title\":\"President\",\"department\":\"Board\",\"stage\":1,\
             \"winner\":\"A\\\"<b>\",\"candidates\":[{\"name\":\"A\\\"<b>\",\"votes\":2},\
             {\"name\":\"Ben\",\"votes\":1}],\"abstain\":0,\"invalid\":0}"
        );
        let html = result_html(&r);
        assert!(!html.contains("<b>"));
        assert!(html.contains("A&quot;&lt;b&gt;"));
        assert!(html.contains("Elected:"));
    }

    #[test]
    fn a_stage_one_result_without_a_winner_says_the_top_three_go_on() {
        let r = PublicResult::from_published(&published(
            r#"{"1":1,"2":1,"abstain":0,"invalid":0}"#,
            Stage::One,
        ))
        .unwrap();
        assert!(result_html(&r).contains("go to stage 2"));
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
        assert!(results.contains(&format!("Elected: {}", nominees[0].1)));
        assert!(results.contains("<td>3</td>"));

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
}
