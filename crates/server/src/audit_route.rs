//! The audit log viewer (`docs/implementation-tasks.md` M7.6-B): paged,
//! filterable by action, with the chain status banner. Operator session
//! required; details are shown exactly as stored, escaped. The page writes
//! nothing.

use axum::{
    extract::{Query, State},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use store::AuditStatus;

use crate::{AppState, escape_html, operator_error_response, web};

/// Rows per page.
const PAGE: u32 = 50;

#[derive(Deserialize)]
pub(crate) struct AuditQuery {
    action: Option<String>,
    before: Option<i64>,
}

fn banner(status: &AuditStatus) -> String {
    match status {
        AuditStatus::Verified { entries, head_hash } => format!(
            "<p class=\"audit-ok\">Audit chain verified: {entries} entries, head \
             <code>{}</code></p>",
            escape_html(head_hash)
        ),
        AuditStatus::Broken { first_bad_id } => {
            format!("<p class=\"audit-broken\">AUDIT CHAIN BROKEN at entry {first_bad_id}</p>")
        }
    }
}

/// `GET /operator/audit?action=&before=`: the audit viewer. Operator session
/// required (the route sits in the protected router).
pub(crate) async fn audit_page(
    State(state): State<AppState>,
    Query(query): Query<AuditQuery>,
) -> Response {
    let back = "/operator/elections";
    let action = query
        .action
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_owned);
    let (status, rows, actions) = match tokio::try_join!(
        state.store.audit_status(),
        state
            .store
            .audit_page(action.as_deref(), query.before, PAGE),
        state.store.audit_actions(),
    ) {
        Ok(parts) => parts,
        Err(error) => return operator_error_response(error, back),
    };

    let mut options = String::from("<option value=\"\">all actions</option>");
    for name in &actions {
        let selected = if action.as_deref() == Some(name.as_str()) {
            " selected"
        } else {
            ""
        };
        options.push_str(&format!(
            "<option value=\"{}\"{selected}>{}</option>",
            escape_html(name),
            escape_html(name)
        ));
    }
    let mut body = format!(
        "{}<form method=get action=\"/operator/audit\">\
         <label>Action <select name=action>{options}</select></label> \
         <button>Filter</button></form>",
        banner(&status)
    );
    body.push_str(
        "<table><thead><tr><th>Id</th><th>Time</th><th>Actor</th><th>Action</th>\
         <th>Detail</th></tr></thead><tbody>",
    );
    if rows.is_empty() {
        body.push_str("<tr><td colspan=5>No audit entries.</td></tr>");
    }
    for entry in &rows {
        body.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            entry.id,
            escape_html(&entry.at),
            escape_html(&entry.actor),
            escape_html(&entry.action),
            escape_html(&entry.detail),
        ));
    }
    body.push_str("</tbody></table>");
    if rows.len() as u32 == PAGE
        && let Some(last) = rows.last()
    {
        let mut older = format!("/operator/audit?before={}", last.id);
        if let Some(action) = &action {
            older.push_str(&format!("&action={}", urlencoding(action)));
        }
        body.push_str(&format!("<p><a href=\"{older}\">Older entries</a></p>"));
    }
    body.push_str("<p><a href=\"/operator/audit/chain.json\">Download audit chain (JSON)</a></p>");
    web::page("Audit log", &body).into_response()
}

/// Percent-encodes an action name for the `older` link. Action names are
/// store data, never trusted markup.
fn urlencoding(raw: &str) -> String {
    raw.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;

    use crate::console::tests::fixture;

    async fn get(f: &crate::console::tests::Fixture, uri: &str) -> (StatusCode, String) {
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
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn the_audit_page_needs_the_operator_session() {
        let f = fixture(false).await;
        let response = f
            .app
            .clone()
            .oneshot(Request::get("/operator/audit").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert!(response.status().is_redirection());
        let (status, _) = get(&f, "/operator/audit").await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn entries_are_shown_escaped_and_the_chain_banner_verifies() {
        let f = fixture(false).await;
        f.store
            .append_audit(
                "operator",
                "test_action",
                "detail with <script>alert(1)</script>",
            )
            .await
            .unwrap();
        let (status, body) = get(&f, "/operator/audit").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Audit chain verified:"));
        assert!(body.contains("audit-ok"));
        assert!(body.contains("test_action"));
        assert!(!body.contains("<script>alert"));
        assert!(body.contains("&lt;script&gt;"));
    }

    #[tokio::test]
    async fn the_action_filter_and_paging_work() {
        let f = fixture(false).await;
        for i in 0..3 {
            f.store
                .append_audit("system", "paging_test", &format!("n={i}"))
                .await
                .unwrap();
        }
        let (status, body) = get(&f, "/operator/audit?action=paging_test").await;
        assert_eq!(status, StatusCode::OK);
        // Three rows; the select option is not a table cell.
        assert_eq!(body.matches("<td>paging_test</td>").count(), 3);
        assert_eq!(body.matches("<tr><td>").count(), 3);
        // before= pages strictly older entries.
        let first_id = f.store.audit_page(None, None, 1).await.unwrap()[0].id;
        let (status, body) = get(
            &f,
            &format!("/operator/audit?action=paging_test&before={first_id}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body.matches("<td>paging_test</td>").count(), 2);
    }

    #[tokio::test]
    async fn a_tampered_row_turns_the_banner_broken() {
        let f = fixture(false).await;
        f.store
            .append_audit("system", "victim", "original")
            .await
            .unwrap();
        // Attack the file the way the store tests do: drop the trigger on a
        // side connection, then edit.
        use sqlx::{ConnectOptions, Executor, sqlite::SqliteConnectOptions};
        let mut conn = SqliteConnectOptions::new()
            .filename(f._dir.path().join(store::MAIN_DB))
            .foreign_keys(false)
            .connect()
            .await
            .unwrap();
        conn.execute("DROP TRIGGER audit_log_no_update")
            .await
            .unwrap();
        conn.execute("UPDATE audit_log SET detail = 'x' WHERE action = 'victim'")
            .await
            .unwrap();
        let (status, body) = get(&f, "/operator/audit").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("AUDIT CHAIN BROKEN"));
        assert!(body.contains("audit-broken"));
    }
}
