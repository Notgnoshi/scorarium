use scorarium_client::Priority;
pub use scorarium_client::SearchResults;
use scorarium_client::open_library::{AuthorSearchHit, WorkHit, author_photo_url, cover_url};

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

/// A person in an external source that matched a search
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalPerson {
    pub record: ExternalRecord,
    pub name: String,
    pub birth_year: Option<Year>,
    pub death_year: Option<Year>,
    /// A photo that may not exist, because a source cannot always tell
    pub photo: Option<HttpUrl>,
    pub work_count: Option<u32>,
    pub top_work: Option<String>,
}

/// Describe an Open Library author hit as a person
fn person(hit: AuthorSearchHit) -> ExternalPerson {
    ExternalPerson {
        birth_year: hit.birth_date.as_deref().and_then(open_library::year),
        death_year: hit.death_date.as_deref().and_then(open_library::year),
        photo: author_photo_url(&hit.olid).try_into().ok(),
        record: ExternalRecord::new(LinkKind::OpenLibrary, hit.olid),
        name: hit.name,
        work_count: hit.work_count,
        top_work: hit.top_work,
    }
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

    /// Search `source` for people that match `query`
    pub async fn search_external_people(
        &self,
        source: Source,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<SearchResults<ExternalPerson>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResults::default());
        }
        match source {
            Source::OpenLibrary => {
                let page = self
                    .client()
                    .open_library()
                    .search_authors(query, offset, limit, Priority::Interactive)
                    .await
                    .map_err(Error::Generic)?;
                Ok(SearchResults {
                    hits: page.hits.into_iter().map(person).collect(),
                    total: page.total,
                })
            }
        }
    }

    /// List the sources that can search for entities of `kind`
    pub fn external_sources_for(&self, kind: EntityKind) -> Vec<Source> {
        match kind {
            EntityKind::Publication | EntityKind::Person => vec![Source::OpenLibrary],
            EntityKind::Work => Vec::new(),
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

    #[tokio::test]
    async fn a_person_search_describes_each_matched_author() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path(), crate::test::options())
            .await
            .unwrap();
        let results = engine
            .search_external_people(Source::OpenLibrary, "clara schumann", 0, 2)
            .await
            .unwrap();
        let photo = |olid| Some(author_photo_url(olid).try_into().unwrap());
        assert_eq!(
            results.hits,
            [
                ExternalPerson {
                    record: ExternalRecord::new(LinkKind::OpenLibrary, "OL364508A"),
                    name: "Clara Schumann".to_string(),
                    birth_year: Some("1819".parse().unwrap()),
                    death_year: Some("1896".parse().unwrap()),
                    photo: photo("OL364508A"),
                    work_count: Some(36),
                    top_work: Some("Correspondence".to_string()),
                },
                ExternalPerson {
                    record: ExternalRecord::new(LinkKind::OpenLibrary, "OL5100814A"),
                    name: "Clara Schumann".to_string(),
                    birth_year: None,
                    death_year: None,
                    photo: photo("OL5100814A"),
                    work_count: Some(11),
                    top_work: Some(
                        "Clara Schumann, Ein K\u{fc}nstlerleben Nach Tageb\u{fc}chern Und Briefen; Volume 3"
                            .to_string()
                    ),
                },
            ]
        );
        assert_eq!(results.total, 10);
    }
}
