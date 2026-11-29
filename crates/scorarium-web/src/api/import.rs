use std::time::Duration;

use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Html;
use scorarium_engine::entity::Source;
use scorarium_engine::{Engine, publication};
use serde::Deserialize;

use crate::api::SUGGESTION_LIMIT;
use crate::auth::ApiSession;
use crate::error::{Error, Result};
use crate::widget::candidate::Candidate;

#[derive(Template)]
#[template(path = "api/candidates.html")]
struct Fragment {
    candidates: Vec<Candidate>,
}

/// Whether a query is worth making a rate-limited external search
fn worth_searching(query: &str) -> bool {
    if publication::looks_like_identifier(query) {
        return false;
    }
    let mut words = query.split_whitespace();
    match (words.next(), words.next()) {
        (Some(_), Some(_)) => true,
        (Some(word), None) => word.chars().count() >= 6,
        (None, _) => false,
    }
}

#[derive(Deserialize)]
pub struct CandidatesQuery {
    q: Option<String>,
    source: String,
}

/// Suggest publications from one external source that match the typed text
pub async fn candidates(
    _session: ApiSession,
    State(engine): State<Engine>,
    axum::extract::Query(query): axum::extract::Query<CandidatesQuery>,
) -> Result<Html<String>> {
    let source: Source = query
        .source
        .parse()
        .map_err(|e: eyre::Report| Error::new(StatusCode::BAD_REQUEST, e))?;
    let text = query.q.as_deref().unwrap_or_default().trim();
    let mut candidates = Vec::new();
    if worth_searching(text) {
        let search = engine.search_external_publications(source, text, 0, SUGGESTION_LIMIT);
        match tokio::time::timeout(Duration::from_secs(3), search).await {
            Ok(Ok(results)) => candidates = results.hits,
            Ok(Err(e)) => tracing::warn!("Failed to search {source} for {text:?}: {e}"),
            Err(_) => tracing::warn!("Timed out searching {source} for {text:?}"),
        }
    }
    let candidates = candidates.iter().filter_map(Candidate::new).collect();
    Ok(Html(Fragment { candidates }.render()?))
}
