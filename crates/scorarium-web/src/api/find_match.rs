use std::time::Duration;

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Html;
use scorarium_engine::Engine;
use scorarium_engine::entity::{EntityKind, Source};
use scorarium_engine::external::ExternalPublication;
use scorarium_engine::link::HttpUrl;
use serde::Deserialize;

use crate::api::Query;
use crate::auth::ApiSession;
use crate::error::{Error, Result};

const PAGE_SIZE: usize = 10;

fn parse_kind(kind: &str) -> Result<EntityKind> {
    Ok(kind
        .parse()
        .map_err(|_| scorarium_engine::Error::NotFound)?)
}

#[derive(Template)]
#[template(path = "api/match_dialog.html")]
struct Dialog {
    kind: EntityKind,
    q: String,
    sources: Vec<Source>,
}

/// Draw a dialog that searches each external source for `kind` in a tab of its own
pub async fn dialog(
    _session: ApiSession,
    State(engine): State<Engine>,
    Path(kind): Path<String>,
    axum::extract::Query(query): axum::extract::Query<Query>,
) -> Result<Html<String>> {
    let kind = parse_kind(&kind)?;
    let sources = engine.external_sources_for(kind);
    if sources.is_empty() {
        return Err(scorarium_engine::Error::NotFound.into());
    }
    let q = query.q.unwrap_or_default().trim().to_owned();
    Ok(Html(Dialog { kind, q, sources }.render()?))
}

struct MatchResult {
    picture: Option<HttpUrl>,
    /// The icon that stands in for a missing picture, and its tooltip
    placeholder: (&'static str, &'static str),
    heading: String,
    /// Up to two lines of extra disambiguation text
    lines: Vec<String>,
    record: HttpUrl,
    source: &'static str,
}

impl MatchResult {
    /// Describe `hit`, or return `None` if its record has no page for a publication
    fn publication(hit: &ExternalPublication) -> Option<MatchResult> {
        let record = hit.record.url(EntityKind::Publication)?;
        let published: Vec<String> = hit
            .publisher
            .iter()
            .cloned()
            .chain(hit.year.map(|year| year.get().to_string()))
            .collect();
        let detail: Vec<String> = [
            hit.contributors.join(", "),
            published.join(", "),
            hit.identifier
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
        let lines = [hit.subtitle.clone().unwrap_or_default(), detail.join(" - ")]
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect();
        Some(MatchResult {
            picture: hit.cover.clone(),
            placeholder: ("bi-book", "No cover"),
            heading: hit.title.clone(),
            lines,
            record,
            source: hit.record.kind().name(),
        })
    }
}

/// The text beneath a page of results, which may hold a button for another page
struct Footer {
    shown: usize,
    total: Option<usize>,
    /// Whether this page failed to load, so that its button repeats it
    failed: bool,
    /// The offset of the page that the button asks for
    next: Option<usize>,
}

enum Body {
    Page {
        results: Vec<MatchResult>,
        footer: Footer,
    },
    NoMatches,
    /// A first page that failed
    Failed,
}

/// What the tab of a first page shows beside its name
enum Count {
    Found(usize),
    Failed,
}

#[derive(Template)]
#[template(path = "api/match_results.html")]
struct Results {
    kind: EntityKind,
    source: Source,
    q: String,
    body: Body,
    count: Option<Count>,
}

#[derive(Deserialize)]
pub struct ResultsQuery {
    source: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    offset: usize,
    /// The total that the previous page reported
    total: Option<usize>,
}

/// Draw one page of the records that one external source holds for the search text
pub async fn results(
    _session: ApiSession,
    State(engine): State<Engine>,
    Path(kind): Path<String>,
    axum::extract::Query(query): axum::extract::Query<ResultsQuery>,
) -> Result<Html<String>> {
    let kind = parse_kind(&kind)?;
    let source: Source = query
        .source
        .parse()
        .map_err(|e: eyre::Report| Error::new(StatusCode::BAD_REQUEST, e))?;
    let ResultsQuery {
        q, offset, total, ..
    } = query;
    let search = match kind {
        EntityKind::Publication => {
            engine.search_external_publications(source, &q, offset, PAGE_SIZE)
        }
        EntityKind::Work | EntityKind::Person => {
            return Err(scorarium_engine::Error::NotFound.into());
        }
    };
    let found = match tokio::time::timeout(Duration::from_secs(10), search).await {
        Ok(Ok(found)) => Some(found),
        Ok(Err(e)) => {
            tracing::warn!("Failed to search {source} for {q:?}: {e}");
            None
        }
        Err(_) => {
            tracing::warn!("Timed out searching {source} for {q:?}");
            None
        }
    };
    let (body, count) = match found {
        Some(found) if offset == 0 && found.hits.is_empty() => {
            (Body::NoMatches, Some(Count::Found(0)))
        }
        Some(found) => {
            let more = !found.hits.is_empty() && offset + PAGE_SIZE < found.total;
            let footer = Footer {
                shown: offset + found.hits.len(),
                total: Some(found.total),
                failed: false,
                next: more.then_some(offset + PAGE_SIZE),
            };
            let results = found
                .hits
                .iter()
                .filter_map(MatchResult::publication)
                .collect();
            let count = (offset == 0).then_some(Count::Found(found.total));
            (Body::Page { results, footer }, count)
        }
        None if offset == 0 => (Body::Failed, Some(Count::Failed)),
        None => {
            let footer = Footer {
                shown: offset,
                total,
                failed: true,
                next: Some(offset),
            };
            let body = Body::Page {
                results: Vec::new(),
                footer,
            };
            (body, None)
        }
    };
    let results = Results {
        kind,
        source,
        q,
        body,
        count,
    };
    Ok(Html(results.render()?))
}
