//! Evidence and audit-chain exports (`docs/implementation-tasks.md` M7.6-C).
//!
//! Each download first writes one audit entry naming what left the system —
//! never the content — then returns the bytes. Operator session required;
//! the routes sit in the protected router.

use axum::{
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::{AppState, live::json_string, operator_error_response};

/// The actor recorded for export entries.
const ACTOR: &str = "operator";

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
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        crate::web::page("Not found", "<h1>Not found</h1>"),
    )
        .into_response()
}

/// `GET /operator/elections/{id}/sessions/{session_id}/evidence.json`: the
/// stored signed package, byte for byte. 404 unless the session is tallied
/// and belongs to the election.
pub(crate) async fn evidence_json(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/console");
    match state.store.session_election_id(session_id).await {
        Ok(Some(id)) if id == election_id => {}
        Ok(_) => return not_found(),
        Err(error) => return operator_error_response(error, &back),
    }
    let tally = match state.store.stored_tally(session_id).await {
        Ok(Some(tally)) => tally,
        Ok(None) => return not_found(),
        Err(error) => return operator_error_response(error, &back),
    };
    // The export entry is written before the bytes leave.
    if let Err(error) = state
        .store
        .record_export(ACTOR, "evidence_exported", &format!("session={session_id}"))
        .await
    {
        return operator_error_response(error, &back);
    }
    attachment(
        &format!("evidence-session-{session_id}.json"),
        tally.package,
    )
}

/// `GET /operator/audit/chain.json`: the whole audit chain as a JSON array
/// in id order. The `audit_exported` entry is written first and names the
/// head from before it, so the file ends one entry past the head it names.
pub(crate) async fn chain_json(State(state): State<AppState>) -> Response {
    let back = "/operator/audit";
    let before = match state.store.audit_entries().await {
        Ok(entries) => entries,
        Err(error) => return operator_error_response(error, back),
    };
    let head = before.last().map_or_else(
        || election_core::audit::GENESIS_HASH.to_owned(),
        |e| e.hash.clone(),
    );
    let entries_in_file = before.len() as u64 + 1;
    if let Err(error) = state
        .store
        .record_export(
            ACTOR,
            "audit_exported",
            &format!("entries={entries_in_file}; head={head}"),
        )
        .await
    {
        return operator_error_response(error, back);
    }
    let entries = match state.store.audit_entries().await {
        Ok(entries) => entries,
        Err(error) => return operator_error_response(error, back),
    };
    let mut out = String::from("[");
    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"id\":{},\"at\":{},\"actor\":{},\"action\":{},\"detail\":{},\
             \"prev_hash\":{},\"hash\":{}}}",
            entry.id,
            json_string(&entry.at),
            json_string(&entry.actor),
            json_string(&entry.action),
            json_string(&entry.detail),
            json_string(&entry.prev_hash),
            json_string(&entry.hash),
        ));
    }
    out.push(']');
    attachment("audit-chain.json", out.into_bytes())
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    use election_core::ballot::Choice;
    use evidence_format::Evidence;
    use tower::ServiceExt;

    use crate::test_fixtures::{VotedSession, closed_voted_session};

    async fn tally_and_publish(voted: &VotedSession) {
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

    async fn get_with(
        voted: &VotedSession,
        cookies: &str,
        uri: &str,
    ) -> (StatusCode, String, String) {
        let response = voted
            .app
            .clone()
            .oneshot(
                Request::get(uri)
                    .header(header::COOKIE, cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let disposition = response
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default();
        let body = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        (
            status,
            disposition,
            String::from_utf8_lossy(&body).into_owned(),
        )
    }

    #[tokio::test]
    async fn the_evidence_download_is_the_stored_package_and_audits_once() {
        let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
        tally_and_publish(&voted).await;
        let uri = format!(
            "/operator/elections/{}/sessions/{}/evidence.json",
            voted.election, voted.session_id
        );
        // Sign in first so the login audit entry is not counted.
        let (cookies, _) = voted.operator_login().await;
        let stored = voted
            .store
            .stored_tally(voted.session_id)
            .await
            .unwrap()
            .unwrap();
        let before = voted.store.audit_entries().await.unwrap().len();
        let (status, disposition, body) = get_with(&voted, &cookies, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            disposition,
            format!(
                "attachment; filename=\"evidence-session-{}.json\"",
                voted.session_id
            )
        );
        // Byte for byte the stored package.
        assert_eq!(body.as_bytes(), stored.package.as_slice());
        // It verifies against the fixture signing public key.
        let evidence = Evidence::from_json(stored.package.as_slice()).unwrap();
        let signing_hex = voted
            .store
            .signing_public_key_hex(voted.election)
            .await
            .unwrap()
            .unwrap();
        let verifying =
            VerifyingKey::from_bytes(&hex::decode(signing_hex).unwrap().try_into().unwrap())
                .unwrap();
        let signature = Signature::from_slice(&hex::decode(&evidence.signature).unwrap()).unwrap();
        assert!(
            verifying
                .verify(&evidence.body.signing_bytes(), &signature)
                .is_ok()
        );
        // Exactly one export entry was added.
        let after = voted.store.audit_entries().await.unwrap();
        assert_eq!(after.len(), before + 1);
        let entry = after.last().unwrap();
        assert_eq!(entry.action, "evidence_exported");
        assert_eq!(entry.detail, format!("session={}", voted.session_id));
        assert!(voted.store.verify_audit_chain().await.is_ok());
    }

    #[tokio::test]
    async fn the_evidence_download_is_404_before_a_tally_and_for_another_election() {
        let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
        // Closed and sealed but not tallied.
        let (cookies, _) = voted.operator_login().await;
        let uri = format!(
            "/operator/elections/{}/sessions/{}/evidence.json",
            voted.election, voted.session_id
        );
        let (status, _, _) = get_with(&voted, &cookies, &uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // A session id under a different election id.
        let other = format!(
            "/operator/elections/{}/sessions/{}/evidence.json",
            voted.election + 50,
            voted.session_id
        );
        let (status, _, _) = get_with(&voted, &cookies, &other).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_chain_download_reverifies_and_audits_once() {
        let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
        let uri = "/operator/audit/chain.json".to_owned();
        let (cookies, _) = voted.operator_login().await;
        let before = voted.store.audit_entries().await.unwrap().len();
        let (status, disposition, body) = get_with(&voted, &cookies, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert!(disposition.contains("audit-chain.json"));
        // The file holds every entry including the export entry itself.
        #[derive(serde::Deserialize)]
        struct Row {
            id: i64,
            at: String,
            actor: String,
            action: String,
            detail: String,
            prev_hash: String,
            hash: String,
        }
        let rows: Vec<Row> =
            serde_json::from_str(&body).unwrap_or_else(|_| panic!("not a JSON array: {body}"));
        assert_eq!(rows.len() as u64, before as u64 + 1);
        // The last record is the export entry; the head it names is the
        // entry right before it.
        let last = rows.last().unwrap();
        assert_eq!(last.action, "audit_exported");
        let named = last
            .detail
            .strip_prefix("entries=")
            .and_then(|rest| rest.split_once("; head="))
            .unwrap();
        assert_eq!(named.0.parse::<u64>().unwrap(), rows.len() as u64);
        assert_eq!(named.1, rows[rows.len() - 2].hash);
        // The whole file re-verifies as a chain.
        let records: Vec<election_core::audit::AuditRecord> = rows
            .iter()
            .map(|r| election_core::audit::AuditRecord {
                id: r.id,
                at: r.at.clone(),
                actor: r.actor.clone(),
                action: r.action.clone(),
                detail: r.detail.clone(),
                prev_hash: r.prev_hash.clone(),
                hash: r.hash.clone(),
            })
            .collect();
        election_core::audit::verify_chain(&records).unwrap();
        // Exactly one entry was added.
        let after = voted.store.audit_entries().await.unwrap();
        assert_eq!(after.len(), before + 1);
        assert_eq!(after.last().unwrap().action, "audit_exported");
    }
}
