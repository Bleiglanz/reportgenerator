//! Embedded HTTP server: minimal `axum` router for the MVP index page.
//!
//! Renders an `<h1>` title plus a table listing each configured database with
//! its driver and live online/offline status. HTML is assembled by hand for
//! now; switching to Tera will happen when the first real report template
//! lands.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::State;
use axum::response::Html;
use axum::routing::get;
use axum::Router;

use crate::db::{PoolRegistry, PoolStatus};

/// Shared application state available to handlers.
#[derive(Debug, Clone)]
pub struct AppState {
    pools: Arc<PoolRegistry>,
}

impl AppState {
    /// Wraps an already-built [`PoolRegistry`] for use by the router.
    #[must_use]
    pub const fn new(pools: Arc<PoolRegistry>) -> Self {
        Self { pools }
    }
}

/// Builds the `axum` [`Router`] with all routes attached.
pub fn router(state: AppState) -> Router {
    Router::new().route("/", get(index)).with_state(state)
}

async fn index(State(state): State<AppState>) -> Html<String> {
    let statuses = state.pools.ping_all().await;
    Html(render_index(&statuses))
}

fn render_index(statuses: &[PoolStatus]) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>Report Generator</title>\
         <style>\
         body{font-family:system-ui,sans-serif;margin:2rem;color:#222;}\
         table{border-collapse:collapse;margin-top:.5rem;}\
         th,td{border:1px solid #ccc;padding:.4rem .8rem;text-align:left;}\
         th{background:#f4f4f4;}\
         .online{color:#0a7a0a;font-weight:600;}\
         .offline{color:#a00;font-weight:600;}\
         .err{color:#666;font-size:.85em;margin-left:.4em;}\
         </style></head><body>",
    );
    out.push_str("<h1>Report Generator</h1>");
    out.push_str("<h2>Databases</h2>");
    if statuses.is_empty() {
        out.push_str("<p><em>No databases configured.</em></p>");
    } else {
        out.push_str(
            "<table><thead><tr><th>ID</th><th>Driver</th><th>Status</th></tr></thead><tbody>",
        );
        for s in statuses {
            // `write!` to a `String` never fails; the `_ =` discards the infallible Result.
            let _ = write!(
                out,
                "<tr><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                escape(&s.id),
                s.driver.as_str(),
                render_status(s),
            );
        }
        out.push_str("</tbody></table>");
    }
    out.push_str("</body></html>");
    out
}

fn render_status(s: &PoolStatus) -> String {
    if s.online {
        return "<span class=\"online\">online</span>".to_owned();
    }
    let mut cell = String::from("<span class=\"offline\">offline</span>");
    if let Some(err) = &s.error {
        let _ = write!(cell, "<span class=\"err\">{}</span>", escape(err));
    }
    cell
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{escape, render_index};
    use crate::config::Driver;
    use crate::db::PoolStatus;

    #[test]
    fn escape_handles_html_metacharacters() {
        assert_eq!(escape("a&b"), "a&amp;b");
        assert_eq!(escape("<x>"), "&lt;x&gt;");
        assert_eq!(escape("\"'"), "&quot;&#x27;");
        assert_eq!(escape("plain"), "plain");
    }

    #[test]
    fn render_index_shows_empty_state() {
        let html = render_index(&[]);
        assert!(html.contains("<h1>Report Generator</h1>"));
        assert!(html.contains("No databases configured"));
        assert!(!html.contains("<table"));
    }

    #[test]
    fn render_index_lists_online_and_offline_rows() {
        let rows = vec![
            PoolStatus {
                id: "warehouse".to_owned(),
                driver: Driver::Postgres,
                online: true,
                error: None,
            },
            PoolStatus {
                id: "legacy".to_owned(),
                driver: Driver::Mssql,
                online: false,
                error: Some("connection refused".to_owned()),
            },
        ];
        let html = render_index(&rows);
        assert!(html.contains("warehouse"));
        assert!(html.contains("postgres"));
        assert!(html.contains(">online<"));
        assert!(html.contains("legacy"));
        assert!(html.contains("mssql"));
        assert!(html.contains(">offline<"));
        assert!(html.contains("connection refused"));
    }

    #[test]
    fn render_index_escapes_db_id_and_error() {
        let rows = vec![PoolStatus {
            id: "<evil>".to_owned(),
            driver: Driver::Sqlite,
            online: false,
            error: Some("<boom>".to_owned()),
        }];
        let html = render_index(&rows);
        assert!(!html.contains("<evil>"));
        assert!(html.contains("&lt;evil&gt;"));
        assert!(html.contains("&lt;boom&gt;"));
    }
}
