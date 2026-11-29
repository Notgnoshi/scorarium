use std::time::Duration;

use scorarium_client::Priority;
use scorarium_client::open_library::{WorkHit, cover_url};

use crate::enrich::open_library;
use crate::link::{ExternalRecord, HttpUrl, LinkKind};
use crate::publication::{self, Identifier, IdentifierKind};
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
    /// Search external sources for publications with titles matching `query`, best match first
    pub async fn search_external_publications(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ExternalPublication>> {
        let query = query.trim();
        if limit == 0 || !worth_searching(query) {
            return Ok(Vec::new());
        }
        let open_library = self.client().open_library();
        let search = open_library.search_works(query, 0, limit, Priority::Interactive);
        let hits = match tokio::time::timeout(Duration::from_secs(3), search).await {
            Ok(Ok(page)) => page.hits,
            Ok(Err(error)) => return Err(Error::Generic(error)),
            Err(_) => {
                return Err(Error::Generic(eyre::eyre!(
                    "Open Library title search timed out"
                )));
            }
        };
        Ok(hits.into_iter().filter_map(publication).collect())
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
        let candidates = engine
            .search_external_publications("bagatelles rondos", 5)
            .await
            .unwrap();
        let title = "Bagatelles, Rondos and Other Shorter Works for Piano".to_string();
        let contributors = vec!["Ludwig van Beethoven".to_string()];
        assert_eq!(
            candidates[..2],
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
    }
}
