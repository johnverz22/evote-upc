//! Publish and visibility tests (`docs/implementation-tasks.md` M7.5-G):
//! every refusal leaves `published_at` empty and no `result_published`
//! entry, a clean publish shows the result everywhere public, and nothing
//! public appears before the publish POST.

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use election_core::ballot::Choice;
use tower::ServiceExt;

use crate::test_fixtures::{
    VotedSession, closed_voted_session, closed_voted_session_flagged, open_voted_session,
};

/// Tallies through the loopback route with the fixture passphrase.
async fn tally(voted: &VotedSession) {
    let (cookies, csrf) = voted.operator_login().await;
    let response = voted
        .app
        .clone()
        .oneshot(
            Request::post(format!(
                "/operator/elections/{}/sessions/{}/tally",
                voted.election, voted.session_id
            ))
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
}

/// The publish POST as the operator, with a typed reason.
async fn publish_post(voted: &VotedSession) -> (StatusCode, String) {
    let (cookies, token) = voted.operator_login().await;
    let response = voted
        .post_form(
            &format!(
                "/operator/elections/{}/sessions/{}/publish",
                voted.election, voted.session_id
            ),
            &cookies,
            format!("csrf={token}&reason=counts%20match"),
        )
        .await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 256)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// `published_at` is still empty and no `result_published` entry exists.
async fn assert_nothing_published(voted: &VotedSession) {
    if let Some(tally) = voted.store.stored_tally(voted.session_id).await.unwrap() {
        assert!(!tally.published);
    }
    let entries = voted
        .store
        .recent_audit(200)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "result_published")
        .count();
    assert_eq!(entries, 0);
}

async fn get_public(voted: &VotedSession, uri: &str) -> String {
    let response = voted.get_public(uri).await;
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    String::from_utf8_lossy(&body).into_owned()
}

#[tokio::test]
async fn publish_is_refused_when_reconciliation_fails() {
    let voted = closed_voted_session(&[Choice::Nominee(1), Choice::Abstain]).await;
    tally(&voted).await;
    // A ballot row that was never sealed: R3's recomputed root no longer
    // matches the recorded one (and R1 sees an unreceipted ballot).
    {
        use sqlx::{ConnectOptions, sqlite::SqliteConnectOptions};
        let mut conn = SqliteConnectOptions::new()
            .filename(voted._dir.path().join(store::BALLOTS_DB))
            .foreign_keys(false)
            .connect()
            .await
            .unwrap();
        let session_u64 = u64::try_from(voted.session_id).unwrap();
        let padding = [0xBB_u8; election_core::ballot::PADDING_LEN];
        let plaintext = election_core::ballot::encode(session_u64, Choice::Abstain, &padding);
        let public = crypto_box::PublicKey::from(
            crate::keys::parse_public_key_hex(
                &std::fs::read_to_string(crate::test_fixtures::keys_dir().join("election.pub"))
                    .unwrap(),
            )
            .unwrap(),
        );
        let sealed = public
            .seal(&mut crypto_box::aead::OsRng, &plaintext)
            .unwrap();
        sqlx::query(
            "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
             VALUES (?, ?, ?, ?)",
        )
        .bind([0xEE_u8; 16].as_slice())
        .bind(voted.session_id)
        .bind(sealed)
        .bind([0x77_u8; 32].as_slice())
        .execute(&mut conn)
        .await
        .unwrap();
    }
    let (status, _) = publish_post(&voted).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_nothing_published(&voted).await;
}

#[tokio::test]
async fn publish_is_refused_while_an_r4_flag_is_not_acknowledged() {
    let voted = closed_voted_session_flagged(&[Choice::Nominee(1), Choice::Abstain]).await;
    tally(&voted).await;
    // R1 to R3 pass; only the device-less voter is flagged.
    let check = voted
        .store
        .publish_check(voted.session_id, store::SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(!check.allowed);
    assert!(matches!(
        check.reconciliation.r4,
        election_core::reconcile::R4::Flagged(_)
    ));
    let (status, _) = publish_post(&voted).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_nothing_published(&voted).await;
}

#[tokio::test]
async fn publish_is_refused_without_a_tally() {
    let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
    let (status, _) = publish_post(&voted).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // There is not even a tallies row; the audit check still holds.
    let entries = voted
        .store
        .recent_audit(200)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "result_published")
        .count();
    assert_eq!(entries, 0);
}

#[tokio::test]
async fn publish_is_refused_while_the_session_is_open() {
    let voted = open_voted_session(&[Choice::Nominee(1)]).await;
    let (status, _) = publish_post(&voted).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let entries = voted
        .store
        .recent_audit(200)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "result_published")
        .count();
    assert_eq!(entries, 0);
}

#[tokio::test]
async fn a_published_result_shows_everywhere_and_elects_the_position() {
    // Two votes for nominee one of three voters: 3 * 2 >= 2 * 3, a stage 1 win.
    let voted =
        closed_voted_session(&[Choice::Nominee(1), Choice::Nominee(1), Choice::Abstain]).await;
    tally(&voted).await;
    // Nothing public before the publish POST.
    for uri in ["/results", "/session/state", "/display"] {
        let body = get_public(&voted, uri).await;
        assert!(!body.contains("Fixture One"), "{uri} leaked a name");
        assert!(!body.contains("Fixture Two"), "{uri} leaked a name");
    }
    let (status, _) = publish_post(&voted).await;
    assert_eq!(status, StatusCode::SEE_OTHER);

    for uri in ["/results", "/session/state", "/display"] {
        let body = get_public(&voted, uri).await;
        assert!(body.contains("Fixture One"), "{uri} lacks the result");
    }
    // The position is elected.
    let positions = voted.store.positions(voted.election).await.unwrap();
    let position = positions
        .iter()
        .find(|p| p.id == voted.position_id)
        .unwrap();
    assert_eq!(position.state, "elected");
}
