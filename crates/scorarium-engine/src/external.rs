use scorarium_client::Priority;
pub use scorarium_client::SearchResults;
use scorarium_client::open_library::{WorkHit, cover_url};

use crate::enrich::open_library;
use crate::entity::{EntityKind, Source};
use crate::link::{ExternalRecord, HttpUrl, LinkKind};
use crate::publication::{Identifier, IdentifierKind};
use crate::value::Year;
use crate::{Engine, Error, Result};

/// A publication that an external source holds
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalPublication {
    /// The edition's record in the source
    pub record: ExternalRecord,
    pub title: String,
    pub subtitle: Option<String>,
    pub contributors: Vec<String>,
    pub publisher: Option<String>,
    /// The edition's publication year
    pub year: Option<Year>,
    /// The edition's cover image, or the work's when the edition has none
    pub cover: Option<HttpUrl>,
    /// The ISBN or ISMN that identifies the edition
    pub identifier: Option<Identifier>,
}

/// Describe an Open Library hit as a publication, or `None` when it has no edition
fn publication(hit: WorkHit) -> Option<ExternalPublication> {
    let edition = hit.edition?;
    let cover = edition
        .cover_id
        .or(hit.cover_id)
        .and_then(|id| cover_url(id).try_into().ok());
    let identifier = edition
        .isbn_13
        .iter()
        .chain(&edition.isbn_10)
        .find_map(|raw| Identifier::new(IdentifierKind::Isbn, raw).ok());
    Some(ExternalPublication {
        title: edition.title,
        subtitle: edition.subtitle,
        contributors: hit.authors.into_iter().map(|author| author.name).collect(),
        publisher: edition.publishers.into_iter().next(),
        year: edition.publish_date.as_deref().and_then(open_library::year),
        cover,
        identifier,
        record: ExternalRecord::new(LinkKind::OpenLibrary, edition.olid),
    })
}

impl Engine {
    /// Search `source` for publications that match `query`
    pub async fn search_external_publications(
        &self,
        source: Source,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<SearchResults<ExternalPublication>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResults::default());
        }
        match source {
            Source::OpenLibrary => {
                let page = self
                    .client()
                    .open_library()
                    .search_works(query, offset, limit, Priority::Interactive)
                    .await
                    .map_err(Error::Generic)?;
                Ok(SearchResults {
                    hits: page.hits.into_iter().filter_map(publication).collect(),
                    total: page.total,
                })
            }
        }
    }

    /// List the sources that can search for entities of `kind`
    pub fn external_sources_for(&self, kind: EntityKind) -> Vec<Source> {
        match kind {
            EntityKind::Publication => vec![Source::OpenLibrary],
            EntityKind::Work | EntityKind::Person => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_publication_search_describes_each_matched_edition() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path(), crate::test::options())
            .await
            .unwrap();
        let results = engine
            .search_external_publications(Source::OpenLibrary, "bagatelles rondos", 0, 5)
            .await
            .unwrap();
        let title = "Bagatelles, Rondos and Other Shorter Works for Piano".to_string();
        let contributors = vec!["Ludwig van Beethoven".to_string()];
        assert_eq!(
            results.hits[..2],
            [
                ExternalPublication {
                    title: title.clone(),
                    subtitle: None,
                    contributors: contributors.clone(),
                    publisher: Some("Dover Publications, Incorporated".to_string()),
                    year: Some("2013".parse().unwrap()),
                    cover: None,
                    identifier: Some(
                        Identifier::new(IdentifierKind::Isbn, "9781306324717").unwrap()
                    ),
                    record: ExternalRecord::new(LinkKind::OpenLibrary, "OL38281852M"),
                },
                ExternalPublication {
                    title,
                    subtitle: None,
                    contributors,
                    publisher: Some("Dover Publications".to_string()),
                    year: Some("1987".parse().unwrap()),
                    cover: Some(
                        "https://covers.openlibrary.org/b/id/310277-M.jpg"
                            .parse()
                            .unwrap()
                    ),
                    identifier: Some(
                        Identifier::new(IdentifierKind::Isbn, "9780486253923").unwrap()
                    ),
                    record: ExternalRecord::new(LinkKind::OpenLibrary, "OL7636066M"),
                },
            ]
        );
        assert_eq!(results.total, 16);
    }
}
