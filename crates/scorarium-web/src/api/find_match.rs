use std::time::Duration;

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Html;
use scorarium_engine::Engine;
use scorarium_engine::entity::{EntityKind, Source};
use scorarium_engine::external::{ExternalPerson, ExternalPublication};
use scorarium_engine::link::HttpUrl;
use serde::Deserialize;

use crate::api::Query;
use crate::auth::ApiSession;
use crate::error::{Error, Result};
use crate::page::library::entity::lifespan;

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

    /// Describe `hit`, or return `None` if its record has no page for a person
    fn person(hit: &ExternalPerson) -> Option<MatchResult> {
        let record = hit.record.url(EntityKind::Person)?;
        let heading = match lifespan(hit.birth_year, hit.death_year) {
            Some(years) => format!("{} ({years})", hit.name),
            None => hit.name.clone(),
        };
        let works = hit
            .work_count
            .map(|count| format!("{count} {}", if count == 1 { "work" } else { "works" }));
        let top_work = hit.top_work.as_ref().map(|title| format!("\"{title}\""));
        let line = match (works, top_work) {
            (Some(works), Some(top_work)) => Some(format!("{works}, including {top_work}")),
            (works, top_work) => works.or(top_work),
        };
        Some(MatchResult {
            picture: hit.photo.clone(),
            placeholder: ("bi-person", "No photo"),
            heading,
            lines: line.into_iter().collect(),
            record,
            source: hit.record.kind().name(),
        })
    }
}

/// One page of drawn hits, with the count of hits before any were dropped
struct Found {
    hits: usize,
    total: usize,
    results: Vec<MatchResult>,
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
    if kind == EntityKind::Work {
        return Err(scorarium_engine::Error::NotFound.into());
    }
    let search = async {
        match kind {
            EntityKind::Publication => {
                let found = engine
                    .search_external_publications(source, &q, offset, PAGE_SIZE)
                    .await?;
                Ok::<_, scorarium_engine::Error>(Found {
                    hits: found.hits.len(),
                    total: found.total,
                    results: found
                        .hits
                        .iter()
                        .filter_map(MatchResult::publication)
                        .collect(),
                })
            }
            EntityKind::Person => {
                let found = engine
                    .search_external_people(source, &q, offset, PAGE_SIZE)
                    .await?;
                Ok(Found {
                    hits: found.hits.len(),
                    total: found.total,
                    results: found.hits.iter().filter_map(MatchResult::person).collect(),
                })
            }
            EntityKind::Work => unreachable!("rejected above"),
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
        Some(found) if offset == 0 && found.hits == 0 => (Body::NoMatches, Some(Count::Found(0))),
        Some(found) => {
            let more = found.hits > 0 && offset + PAGE_SIZE < found.total;
            let footer = Footer {
                shown: offset + found.hits,
                total: Some(found.total),
                failed: false,
                next: more.then_some(offset + PAGE_SIZE),
            };
            let count = (offset == 0).then_some(Count::Found(found.total));
            let results = found.results;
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
