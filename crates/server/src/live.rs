//! The public session state, pushed to browsers (`docs/implementation-tasks.md`
//! M5.3, decision 13).
//!
//! One state value with a version number lives in the controller and is
//! rebuilt on every change. `GET /session/events` sends it over SSE and
//! `GET /session/state` returns the same JSON for polling. Both are public, so
//! the payload is an exact allow-list of display facts: never `R`, turnout,
//! nominees or any voter data.

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::{
    extract::State,
    http::{StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use election_core::session::Stage;

use crate::AppState;
use crate::controller::{LiveSnapshot, PublicPhase};
use crate::escape_html;
use crate::results::{PublicResult, result_html, result_json};

/// At most this many SSE streams at once; the next one gets 503 (decision 13).
pub const MAX_SSE_STREAMS: usize = 1_500;
/// Seconds a refused stream is told to wait.
const RETRY_AFTER_SECONDS: &str = "5";
/// How often an idle stream sends a keep-alive comment.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// Counts open SSE streams. Cheap to clone.
#[derive(Clone, Default)]
pub struct StreamSlots {
    open: Arc<AtomicUsize>,
}

/// Holds one slot; the slot is free again when this is dropped.
pub struct StreamSlot {
    open: Arc<AtomicUsize>,
}

impl StreamSlots {
    /// Takes a slot, or `None` when [`MAX_SSE_STREAMS`] are open.
    #[must_use]
    pub fn try_acquire(&self) -> Option<StreamSlot> {
        let mut open = self.open.load(Ordering::SeqCst);
        loop {
            if open >= MAX_SSE_STREAMS {
                return None;
            }
            match self
                .open
                .compare_exchange(open, open + 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => {
                    return Some(StreamSlot {
                        open: self.open.clone(),
                    });
                }
                Err(actual) => open = actual,
            }
        }
    }

    /// How many streams are open now.
    #[must_use]
    pub fn open(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Who may vote, in words, for a stored scope.
#[must_use]
pub fn scope_text(kind: &str, district: Option<&str>, section: Option<&str>) -> String {
    match (kind, district, section) {
        ("district", Some(district), _) => format!("Voters of District {district}"),
        ("section", Some(district), Some(section)) => {
            format!("Voters of Section {section}, District {district}")
        }
        ("section", None, Some(section)) => format!("Voters of Section {section}"),
        _ => "All registered voters".to_owned(),
    }
}

fn phase_name(phase: PublicPhase) -> &'static str {
    match phase {
        PublicPhase::Waiting => "waiting",
        PublicPhase::Open => "open",
        PublicPhase::Closing => "closing",
        PublicPhase::Paused => "paused",
        PublicPhase::Closed => "closed",
    }
}

pub(crate) fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The published result the public may see right now (M7.5, decision 13):
/// while no session is shown, or after a close, only the result of that very
/// position and stage. Never a result for a session that is open or paused,
/// and never one that is not published, because only published tallies reach
/// the snapshot at all.
#[must_use]
pub fn visible_result(snapshot: &LiveSnapshot) -> Option<&PublicResult> {
    let result = snapshot.result.as_deref()?;
    let state = &snapshot.state;
    match state.phase {
        PublicPhase::Waiting => Some(result),
        PublicPhase::Closed
            if state.position_id == Some(result.position_id)
                && state.stage == Some(result.stage) =>
        {
            Some(result)
        }
        _ => None,
    }
}

/// The JSON that both the stream and the polling endpoint send. These are all
/// the keys there are.
#[must_use]
pub fn state_json(snapshot: &LiveSnapshot) -> String {
    let state = &snapshot.state;
    let (title, scope) = match (&snapshot.info, state.phase) {
        (Some(info), phase) if phase != PublicPhase::Waiting => {
            (json_string(&info.title), json_string(&info.scope))
        }
        _ => ("null".to_owned(), "null".to_owned()),
    };
    let stage = match (state.stage, state.phase) {
        (Some(Stage::One), phase) if phase != PublicPhase::Waiting => "1",
        (Some(Stage::Two), phase) if phase != PublicPhase::Waiting => "2",
        _ => "null",
    };
    let election = match (&snapshot.info, state.phase) {
        (Some(info), phase) if phase != PublicPhase::Waiting => json_string(&info.election),
        _ => "null".to_owned(),
    };
    // The stage with its name, "Stage 1: Nomination". The number in `stage` stays.
    let stage_label = match (&snapshot.info, state.stage, state.phase) {
        (Some(info), Some(stage), phase) if phase != PublicPhase::Waiting => {
            json_string(&info.stage_names.label_for(stage))
        }
        _ => "null".to_owned(),
    };
    let result = visible_result(snapshot).map_or_else(|| "null".to_owned(), result_json);
    format!(
        "{{\"version\":{},\"phase\":\"{}\",\"election\":{election},\"position_title\":{title},\
         \"scope\":{scope},\"stage\":{stage},\"stage_label\":{stage_label},\"remaining_ms\":{},\"ballot_delay_max_seconds\":{},\
         \"result\":{result}}}",
        state.version,
        phase_name(state.phase),
        state.remaining_ms,
        state.ballot_delay_max_seconds,
    )
}

fn no_store<R: IntoResponse>(body: R) -> Response {
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// `GET /session/state`: the current state as JSON, for polling.
pub(crate) async fn state_json_response(State(state): State<AppState>) -> Response {
    no_store((
        [(header::CONTENT_TYPE, "application/json")],
        state_json(&state.controller.live_snapshot()),
    ))
}

/// Large public venue display, using the same live state as voter pages.
pub(crate) async fn display_page(State(state): State<AppState>) -> Response {
    let snapshot = state.controller.live_snapshot();
    let election = snapshot
        .info
        .as_ref()
        .map_or_else(String::new, |i| escape_html(&i.election));
    let live = live_block(&snapshot, false);
    // Server-rendered; the script reloads the page when this id changes.
    let (result_id, result) = visible_result(&snapshot).map_or_else(
        || (String::new(), String::new()),
        |r| (r.session_id.to_string(), result_html(r)),
    );
    let body = format!(
        "<link rel=\"stylesheet\" href=\"/assets/display.css\"><div class=\"venue-display\"><h1 data-field=\"election\">{election}</h1>{live}\
         <div id=\"result-block\" data-result-id=\"{result_id}\">{result}</div></div>"
    );
    no_store(crate::web::page("Venue display", &body))
}

/// `GET /session/events`: the current state on connect, then every change.
pub(crate) async fn events(State(state): State<AppState>) -> Response {
    let Some(slot) = state.sse_slots.try_acquire() else {
        return no_store((
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, RETRY_AFTER_SECONDS)],
            "Too many live connections. The page will check again by itself.",
        ));
    };
    // Mark the current version as seen before reading the state, so a change
    // that lands in between still wakes the stream.
    let mut receiver = state.controller.subscribe();
    receiver.borrow_and_update();
    let controller = state.controller.clone();
    let stream = futures_util::stream::unfold(
        (receiver, controller, slot, true),
        |(mut receiver, controller, slot, first)| async move {
            if !first && receiver.changed().await.is_err() {
                return None;
            }
            let body = state_json(&controller.live_snapshot());
            let event: Result<Event, Infallible> = Ok(Event::default().data(body));
            Some((event, (receiver, controller, slot, false)))
        },
    );
    no_store(Sse::new(stream).keep_alive(KeepAlive::new().interval(KEEP_ALIVE)))
}

/// The announcement block of a voter page, driven by `session-live.js`.
///
/// Every phase is rendered and only the current one is shown, so the script
/// only toggles blocks and sets text; it never builds markup. With
/// `ballot_link` the block also holds the link to the ballot, hidden until the
/// script's random delay has passed (decision 14).
#[must_use]
pub fn live_block(snapshot: &LiveSnapshot, ballot_link: bool) -> String {
    let phase = snapshot.state.phase;
    let (title, scope) = snapshot.info.as_ref().map_or_else(
        || (String::new(), String::new()),
        |info| (escape_html(&info.title), escape_html(&info.scope)),
    );
    let stage = match snapshot.state.stage {
        Some(Stage::Two) => Stage::Two,
        _ => Stage::One,
    };
    let stage_label = snapshot.info.as_ref().map_or_else(
        || election_core::setup::StageNames::defaults().label_for(stage),
        |info| info.stage_names.label_for(stage),
    );
    let stage_label = escape_html(&stage_label);
    let mut out = format!(
        "<div id=\"session-live\" data-ballot=\"{}\" data-version=\"{}\" aria-live=\"polite\">",
        u8::from(ballot_link),
        snapshot.state.version
    );
    let section = |name: &str, body: &str| {
        let hidden = if phase_name(phase) == name {
            ""
        } else {
            " hidden"
        };
        format!("<section data-phase=\"{name}\"{hidden}>{body}</section>")
    };
    let announcement = format!(
        "<p><strong data-field=\"title\">{title}</strong>, \
         <span data-field=\"stage_label\">{stage_label}</span></p>\
         <p>Who may vote: <span data-field=\"scope\">{scope}</span></p>"
    );
    out.push_str(&section("waiting", "<p>No position is open.</p>"));
    out.push_str(&section(
        "open",
        &format!("{announcement}<p class=\"timer\">Time left: <span data-field=\"countdown\" aria-live=\"off\">&nbsp;</span></p>"),
    ));
    out.push_str(&section(
        "closing",
        &format!("{announcement}<p>Voting is closing.</p>"),
    ));
    out.push_str(&section(
        "paused",
        &format!("{announcement}<p>Voting is paused. Please wait for the operator.</p>"),
    ));
    out.push_str(&section(
        "closed",
        &format!("{announcement}<p>Voting is closed.</p>"),
    ));
    if ballot_link {
        out.push_str(
            "<p id=\"ballot-link\" hidden><a class=\"button\" href=\"/vote/ballot\">Open the ballot</a></p>",
        );
    }
    out.push_str("</div>");
    out.push_str(
        "<noscript><p><a class=\"button\" href=\"/vote\">Refresh this page</a> to see changes.</p>",
    );
    if ballot_link {
        out.push_str("<p><a class=\"button\" href=\"/vote/ballot\">Open the ballot</a></p>");
    }
    out.push_str("</noscript>");
    out.push_str("<script src=\"/assets/session-live.js\" defer></script>");
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::{
        body::{Body, BodyDataStream},
        http::{Request, StatusCode, header},
    };
    use election_core::session::Stage;
    use futures_util::StreamExt;
    use tower::ServiceExt;

    use super::{MAX_SSE_STREAMS, scope_text};
    use crate::console::tests::{Fixture, fetch, fixture};

    async fn connect(f: &Fixture) -> axum::response::Response {
        f.app
            .clone()
            .oneshot(Request::get("/session/events").body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    /// The JSON of the next event on a stream.
    async fn next_event(stream: &mut BodyDataStream) -> String {
        let chunk = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("an event arrives in time")
            .expect("the stream is open")
            .unwrap();
        String::from_utf8(chunk.to_vec())
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("data:"))
            .expect("a data line")
            .trim()
            .to_owned()
    }

    #[test]
    fn scope_text_names_who_may_vote() {
        assert_eq!(scope_text("national", None, None), "All registered voters");
        assert_eq!(
            scope_text("district", Some("North"), None),
            "Voters of District North"
        );
        assert_eq!(
            scope_text("section", Some("North"), Some("Alpha")),
            "Voters of Section Alpha, District North"
        );
    }

    #[tokio::test]
    async fn the_first_event_is_the_current_state_and_polling_matches_it() {
        let f = fixture(true).await;
        let response = connect(&f).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/event-stream")
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let mut stream = response.into_body().into_data_stream();
        let first = next_event(&mut stream).await;
        let waiting = "{\"version\":0,\"phase\":\"waiting\",\"election\":null,\"position_title\":null,\
                       \"scope\":null,\"stage\":null,\"stage_label\":null,\"remaining_ms\":0,\"ballot_delay_max_seconds\":20,\"result\":null}";
        assert_eq!(first, waiting);

        let (status, polled) = fetch(&f, "/session/state").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(polled, first);

        // A session in progress: connecting later still starts with its state, and
        // the polling body is byte for byte the same as the stream's.
        f.pass_gate().await;
        f.controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        f.clock.advance_ms(1_000);
        let mut late = connect(&f).await.into_body().into_data_stream();
        let pushed = next_event(&mut late).await;
        let (_, polled) = fetch(&f, "/session/state").await;
        assert_eq!(pushed, polled);
        let open = "{\"version\":1,\"phase\":\"open\",\"election\":\"Test\",\"position_title\":\"Position 0\",\
                    \"scope\":\"All registered voters\",\"stage\":1,\"stage_label\":\"Stage 1: Nomination\",\"remaining_ms\":59000,\
                    \"ballot_delay_max_seconds\":20,\"result\":null}";
        // The payload is an exact allow-list: nothing else (no R, turnout,
        // nominees or voter data) can be in it.
        assert_eq!(pushed, open);
        let response = f
            .app
            .clone()
            .oneshot(Request::get("/session/state").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    }

    #[tokio::test]
    async fn venue_display_is_public_no_store_and_contains_only_public_session_fields() {
        let f = fixture(true).await;
        let response = f
            .app
            .clone()
            .oneshot(Request::get("/display").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let html = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = String::from_utf8(html.to_vec()).unwrap();
        assert!(html.contains("Venue display"));
        assert!(html.contains("No position is open"));
        assert!(html.contains("display.css"));
        assert!(!html.contains("turnout"));
        assert!(!html.contains("nominee"));
        assert!(!html.contains("registered_count"));
    }

    #[tokio::test]
    async fn start_extend_void_and_close_each_push_an_event() {
        let f = fixture(true).await;
        f.pass_gate().await;
        let [first, ..] = f.positions;
        let mut stream = connect(&f).await.into_body().into_data_stream();
        assert!(next_event(&mut stream).await.contains("\"waiting\""));

        let started = f.controller.start(first, Stage::One, 60).await.unwrap();
        let event = next_event(&mut stream).await;
        assert!(
            event.contains("\"version\":1,\"phase\":\"open\""),
            "{event}"
        );
        assert!(event.contains("\"remaining_ms\":60000"));

        f.controller
            .extend(started.session_id, 30, "slow network")
            .await
            .unwrap();
        let event = next_event(&mut stream).await;
        assert!(
            event.contains("\"version\":2,\"phase\":\"open\""),
            "{event}"
        );
        assert!(event.contains("\"remaining_ms\":90000"));

        f.controller.void(first, "rerun").await.unwrap();
        let event = next_event(&mut stream).await;
        assert!(
            event.contains("\"version\":3,\"phase\":\"waiting\""),
            "{event}"
        );

        f.controller.start(first, Stage::One, 60).await.unwrap();
        assert!(next_event(&mut stream).await.contains("\"open\""));
        let session = f.store.unfinished_session().await.unwrap().unwrap();
        f.controller.close_now(session.id).await.unwrap();
        // Closing and the close itself may arrive as one coalesced event.
        let mut last = next_event(&mut stream).await;
        if last.contains("\"closing\"") {
            last = next_event(&mut stream).await;
        }
        assert!(last.contains("\"phase\":\"closed\""), "{last}");
    }

    #[tokio::test]
    async fn a_restart_pushes_paused_and_a_resume_pushes_open() {
        let f = fixture(true).await;
        f.pass_gate().await;
        let started = f
            .controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        let mut stream = connect(&f).await.into_body().into_data_stream();
        assert!(next_event(&mut stream).await.contains("\"open\""));
        f.controller.recover().await.unwrap();
        let paused = next_event(&mut stream).await;
        assert!(paused.contains("\"phase\":\"paused\""), "{paused}");
        assert!(paused.contains("\"remaining_ms\":0"));
        f.controller
            .resume(started.session_id, 45, "power cut")
            .await
            .unwrap();
        let open = next_event(&mut stream).await;
        assert!(open.contains("\"phase\":\"open\""));
        assert!(open.contains("\"remaining_ms\":45000"));
    }

    #[tokio::test]
    async fn the_1501st_stream_is_refused_with_retry_after() {
        let f = fixture(true).await;
        let mut held = Vec::with_capacity(MAX_SSE_STREAMS);
        for _ in 0..MAX_SSE_STREAMS {
            let response = connect(&f).await;
            assert_eq!(response.status(), StatusCode::OK);
            held.push(response);
        }
        let refused = connect(&f).await;
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(refused.headers().contains_key(header::RETRY_AFTER));
        // The polling fallback is not limited.
        assert_eq!(fetch(&f, "/session/state").await.0, StatusCode::OK);
        // A closed stream frees its slot.
        held.pop();
        assert_eq!(connect(&f).await.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_thousand_subscribers_all_hear_a_change() {
        let f = fixture(true).await;
        f.pass_gate().await;
        let mut receivers: Vec<_> = (0..1_000).map(|_| f.controller.subscribe()).collect();
        for receiver in &mut receivers {
            receiver.borrow_and_update();
        }
        f.controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        for receiver in &mut receivers {
            assert!(receiver.has_changed().unwrap());
            assert_eq!(*receiver.borrow_and_update(), 1);
        }
    }

    #[tokio::test]
    async fn the_ballot_delay_setting_is_validated_audited_and_pushed() {
        let f = fixture(true).await;
        let (status, page) = fetch(&f, "/operator/settings").await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("name=\"ballot_delay_max_seconds\""));
        assert!(page.contains("min=\"0\" max=\"20\" value=\"20\""));

        let mut stream = connect(&f).await.into_body().into_data_stream();
        assert!(next_event(&mut stream).await.contains("\"version\":0"));

        let form = |delay: &str| {
            format!("s1_default_seconds=60&s2_default_seconds=60&ballot_delay_max_seconds={delay}")
        };
        for bad in ["21", "-1"] {
            let (status, ..) = f.post("/operator/settings", &form(bad)).await;
            assert_ne!(status, StatusCode::SEE_OTHER, "{bad}");
        }
        assert_eq!(f.store.ballot_delay_max_seconds().await.unwrap(), 20);

        let (status, ..) = f.post("/operator/settings", &form("5")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(f.store.ballot_delay_max_seconds().await.unwrap(), 5);
        let event = next_event(&mut stream).await;
        assert!(event.contains("\"version\":1"), "{event}");
        assert!(event.contains("\"ballot_delay_max_seconds\":5"), "{event}");
        let audited = f
            .store
            .recent_audit(5)
            .await
            .unwrap()
            .into_iter()
            .find(|e| e.action == "settings_updated")
            .unwrap();
        assert!(audited.detail.contains("ballot_delay_max_seconds=5"));

        // Zero is allowed: no wait at all.
        let (status, ..) = f.post("/operator/settings", &form("0")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert!(
            fetch(&f, "/session/state")
                .await
                .1
                .contains("\"ballot_delay_max_seconds\":0")
        );
    }

    #[tokio::test]
    async fn the_page_block_shows_only_the_current_phase_and_loads_no_inline_script() {
        let f = fixture(true).await;
        f.pass_gate().await;
        let visible = |html: &str| -> Vec<String> {
            html.split("<section data-phase=\"")
                .skip(1)
                .filter(|part| {
                    let end = part.find('>').unwrap();
                    !part[..end].contains("hidden")
                })
                .map(|part| part[..part.find('"').unwrap()].to_owned())
                .collect()
        };
        let waiting = super::live_block(&f.controller.live_snapshot(), true);
        assert_eq!(visible(&waiting), ["waiting"]);
        assert!(waiting.contains("id=\"ballot-link\" hidden"));
        assert!(waiting.contains("<script src=\"/assets/session-live.js\" defer></script>"));
        assert!(!waiting.contains("<script>"));
        assert!(waiting.contains("<noscript>"));

        let started = f
            .controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        let open = super::live_block(&f.controller.live_snapshot(), false);
        assert_eq!(visible(&open), ["open"]);
        assert!(open.contains("Position 0"));
        assert!(!open.contains("ballot-link"));

        f.controller.recover().await.unwrap();
        assert_eq!(
            visible(&super::live_block(&f.controller.live_snapshot(), true)),
            ["paused"]
        );
        f.controller.void(f.positions[0], "rerun").await.unwrap();
        let _ = started;
        assert_eq!(
            visible(&super::live_block(&f.controller.live_snapshot(), true)),
            ["waiting"]
        );
    }
}
