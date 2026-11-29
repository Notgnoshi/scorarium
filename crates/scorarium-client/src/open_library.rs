use std::collections::HashMap;
use std::time::Duration;

use eyre::{WrapErr, eyre};
use http::HeaderMap;
use serde::Deserialize;
use url::Url;

use crate::rate_limited_client::{Limits, RateLimitedClient};
use crate::{Priority, SearchResults, UserAgent};

const BASE: &str = "https://openlibrary.org/";

/// only what [AuthorSearchHit] uses
const AUTHOR_SEARCH_FIELDS: &str = "key,name,birth_date,death_date,work_count,top_work";

/// only what [WorkHit], [AuthorHit], and [EditionHit] use
const SEARCH_FIELDS: &str = "key,title,subtitle,author_name,author_key,first_publish_year,cover_i,editions,editions.key,editions.isbn,editions.publisher,editions.publish_date,editions.title,editions.subtitle,editions.cover_i";

/// Open Library limits us to one request per second, and three per second for a request identified
/// by a User-Agent carrying contact info
pub(crate) fn limits(user_agent: &UserAgent) -> Limits {
    let min_interval = if user_agent.contact.is_some() {
        Duration::from_millis(334)
    } else {
        Duration::from_secs(1)
    };
    Limits {
        min_interval,
        timeout: Duration::from_secs(10),
    }
}

/// The Open Library API.
///
/// Open Library describes the same book at two levels: a work is the abstract book, and an edition
/// is one printing of it.
pub struct OpenLibrary<'a> {
    client: &'a RateLimitedClient,
}

impl<'a> OpenLibrary<'a> {
    pub(crate) fn new(client: &'a RateLimitedClient) -> OpenLibrary<'a> {
        OpenLibrary { client }
    }

    /// Look up the edition an ISBN names.
    ///
    /// The response will contain OLIDs for the authors, so the caller will need to follow this call
    /// up with one to [OpenLibrary::author]
    pub async fn edition_by_isbn(
        &self,
        isbn: &str,
        priority: Priority,
    ) -> eyre::Result<Option<Edition>> {
        let url = url(["isbn", &format!("{isbn}.json")])?;
        let raw: Option<RawEdition> = self
            .client
            .get_json(url, HeaderMap::new(), priority)
            .await?;
        Ok(raw.map(Edition::from))
    }

    /// Look up an edition by an OLID
    pub async fn edition(&self, olid: &str, priority: Priority) -> eyre::Result<Option<Edition>> {
        let url = url(["books", &format!("{olid}.json")])?;
        let raw: Option<RawEdition> = self
            .client
            .get_json(url, HeaderMap::new(), priority)
            .await?;
        Ok(raw.map(Edition::from))
    }

    /// Look up an author by an OLID like "OL127077A".
    pub async fn author(&self, olid: &str, priority: Priority) -> eyre::Result<Option<Author>> {
        let url = url(["authors", &format!("{olid}.json")])?;
        let raw: Option<RawAuthor> = self
            .client
            .get_json(url, HeaderMap::new(), priority)
            .await?;
        Ok(raw.map(Author::from))
    }

    /// List the editions of the work `olid`, such as "OL45804W"
    ///
    /// Open Library returns the first 50 editions at most.
    pub async fn work_editions(
        &self,
        olid: &str,
        priority: Priority,
    ) -> eyre::Result<Option<Vec<Edition>>> {
        let url = url(["works", olid, "editions.json"])?;
        let raw: Option<RawEditions> = self
            .client
            .get_json(url, HeaderMap::new(), priority)
            .await?;
        Ok(raw.map(|raw| raw.entries.into_iter().map(Edition::from).collect()))
    }

    /// Search for works that have an edition and match `query` in any field
    ///
    /// Deciding when a query is long enough to be worth sending, and debouncing keystrokes, is the
    /// responsibility of the caller.
    pub async fn search_works(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
        priority: Priority,
    ) -> eyre::Result<SearchResults<WorkHit>> {
        let mut url = url(["search.json"])?;
        url.query_pairs_mut()
            .append_pair("q", &format!("{} edition_count:[1 TO *]", escape(query)))
            .append_pair("offset", &offset.to_string())
            .append_pair("limit", &limit.to_string())
            .append_pair("fields", SEARCH_FIELDS);

        let results: RawSearch = self
            .client
            .get_json(url.clone(), HeaderMap::new(), priority)
            .await?
            .ok_or_else(|| eyre!("GET {url} responded 404"))?;
        Ok(SearchResults {
            hits: results.docs.into_iter().map(WorkHit::from).collect(),
            total: results.num_found,
        })
    }

    /// Search for authors whose names match `query`
    pub async fn search_authors(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
        priority: Priority,
    ) -> eyre::Result<SearchResults<AuthorSearchHit>> {
        let mut url = url(["search", "authors.json"])?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("offset", &offset.to_string())
            .append_pair("limit", &limit.to_string())
            .append_pair("fields", AUTHOR_SEARCH_FIELDS);

        let results: RawAuthorSearch = self
            .client
            .get_json(url.clone(), HeaderMap::new(), priority)
            .await?
            .ok_or_else(|| eyre!("GET {url} responded 404"))?;
        Ok(SearchResults {
            hits: results
                .docs
                .into_iter()
                .map(AuthorSearchHit::from)
                .collect(),
            total: results.num_found,
        })
    }
}

/// An author that matched a search
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorSearchHit {
    /// "OL364508A"
    pub olid: String,
    pub name: String,
    pub birth_date: Option<String>,
    pub death_date: Option<String>,
    pub work_count: Option<u32>,
    pub top_work: Option<String>,
}

/// Get the URL of an author's photo, which answers 404 when the author has none
pub fn author_photo_url(olid: &str) -> Url {
    Url::parse(&format!(
        "https://covers.openlibrary.org/a/olid/{olid}-M.jpg?default=false"
    ))
    .expect("a literal URL with an OLID")
}

#[derive(Deserialize)]
struct RawAuthorSearch {
    #[serde(rename = "numFound")]
    num_found: usize,
    #[serde(default)]
    docs: Vec<RawAuthorSearchHit>,
}

#[derive(Deserialize)]
struct RawAuthorSearchHit {
    key: String,
    name: String,
    birth_date: Option<String>,
    death_date: Option<String>,
    work_count: Option<u32>,
    top_work: Option<String>,
}

impl From<RawAuthorSearchHit> for AuthorSearchHit {
    fn from(raw: RawAuthorSearchHit) -> Self {
        AuthorSearchHit {
            olid: raw.key,
            name: raw.name,
            birth_date: raw.birth_date,
            death_date: raw.death_date,
            work_count: raw.work_count,
            top_work: raw.top_work,
        }
    }
}

/// Escape search syntax the way Open Library's `fully_escape_query` does.
///
/// Unescaped syntax makes the search answer HTTP 500 once the edition filter is appended. Unlike
/// `fully_escape_query`, this also escapes `*`, which would otherwise be a wildcard that inflates
/// the total.
fn escape(query: &str) -> String {
    const SPECIAL: &str = "[](){}:\"-+?~^/\\,'*";
    let escaped: String = query
        .chars()
        .flat_map(|c| SPECIAL.contains(c).then_some('\\').into_iter().chain([c]))
        .collect();
    escaped
        .split(' ')
        .map(|word| match word {
            "AND" | "OR" | "NOT" => word.to_lowercase(),
            _ => word.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One printing of a book, as Open Library records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edition {
    /// "OL7636066M"
    pub olid: String,
    pub title: String,
    pub subtitle: Option<String>,
    /// Author OLIDs in the edition's order; resolve them with [OpenLibrary::author].
    pub authors: Vec<String>,
    /// Free text, such as "Tony Ross (Illustrator)"
    pub contributions: Vec<String>,
    pub by_statement: Option<String>,
    pub publishers: Vec<String>,
    /// Free text, such as "July 1, 1987"
    pub publish_date: Option<String>,
    pub isbn_10: Vec<String>,
    pub isbn_13: Vec<String>,
    pub number_of_pages: Option<u32>,
    /// Cover ids for covers.openlibrary.org
    pub covers: Vec<i64>,
    /// Work OLIDs, such as "OL1258206W"
    pub works: Vec<String>,
}

impl Edition {
    /// The edition's page on Open Library, such as https://openlibrary.org/books/OL7636066M
    pub fn url(&self) -> String {
        format!("{BASE}books/{}", self.olid)
    }
}

/// Return the URL of the cover image `id`
pub fn cover_url(id: i64) -> Url {
    Url::parse(&format!("https://covers.openlibrary.org/b/id/{id}-M.jpg"))
        .expect("a literal URL with a numeric id")
}

/// Return the URL of the author photo `id`
pub fn photo_url(id: i64) -> Url {
    Url::parse(&format!("https://covers.openlibrary.org/a/id/{id}-M.jpg"))
        .expect("a literal URL with a numeric id")
}

/// A person Open Library credits on an edition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    /// "OL127077A"
    pub olid: String,
    pub name: String,
    pub personal_name: Option<String>,
    pub alternate_names: Vec<String>,
    pub birth_date: Option<String>,
    pub death_date: Option<String>,
    /// Identifiers in other authorities
    pub remote_ids: HashMap<String, String>,
    /// URLs the record lists for the author
    pub links: Vec<String>,
    /// Photo ids for covers.openlibrary.org
    pub photos: Vec<i64>,
}

/// A work as the Open Library search API describes it
///
/// Not an [Edition]. A pick goes back through [OpenLibrary::edition_by_isbn] for the real [Edition]
/// record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkHit {
    /// "OL1258206W"
    pub olid: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub authors: Vec<AuthorHit>,
    /// The earliest edition of the work, not the one that matched.
    pub first_publish_year: Option<u16>,
    /// A cover from any edition of the work, for covers.openlibrary.org
    pub cover_id: Option<i64>,
    pub edition: Option<EditionHit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorHit {
    /// "OL127077A"
    pub olid: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditionHit {
    /// "OL7636066M"
    pub olid: String,
    pub title: String,
    pub subtitle: Option<String>,
    /// A cover id for covers.openlibrary.org
    pub cover_id: Option<i64>,
    pub isbn_13: Vec<String>,
    pub isbn_10: Vec<String>,
    pub publishers: Vec<String>,
    pub publish_date: Option<String>,
}

fn url<const N: usize>(segments: [&str; N]) -> eyre::Result<Url> {
    let mut url = Url::parse(BASE).wrap_err("Failed to parse the Open Library base URL")?;
    url.path_segments_mut()
        .map_err(|()| eyre!("{BASE} cannot have path segments"))?
        .extend(segments);
    Ok(url)
}

fn olid(key: &str) -> String {
    // Open Library records refer to each other by key, "/authors/OL127077A". The OLID is the last
    // segment, and is what its own endpoint is addressed by.
    key.rsplit('/').next().unwrap_or(key).to_string()
}

#[derive(Deserialize)]
struct RawEdition {
    key: String,
    title: String,
    subtitle: Option<String>,
    #[serde(default)]
    authors: Vec<RawKey>,
    #[serde(default)]
    contributions: Vec<String>,
    by_statement: Option<String>,
    #[serde(default)]
    publishers: Vec<String>,
    publish_date: Option<String>,
    #[serde(default)]
    isbn_10: Vec<String>,
    #[serde(default)]
    isbn_13: Vec<String>,
    number_of_pages: Option<u32>,
    #[serde(default)]
    covers: Vec<i64>,
    #[serde(default)]
    works: Vec<RawKey>,
}

#[derive(Deserialize)]
struct RawEditions {
    #[serde(default)]
    entries: Vec<RawEdition>,
}

#[derive(Deserialize)]
struct RawAuthor {
    key: String,
    name: String,
    personal_name: Option<String>,
    #[serde(default)]
    alternate_names: Vec<String>,
    birth_date: Option<String>,
    death_date: Option<String>,
    #[serde(default)]
    remote_ids: HashMap<String, String>,
    #[serde(default)]
    links: Vec<RawLink>,
    #[serde(default)]
    photos: Vec<i64>,
}

/// A URL an editor attached to a record.
#[derive(Deserialize)]
struct RawLink {
    url: Option<String>,
}

/// How Open Library refers to another record.
#[derive(Deserialize)]
struct RawKey {
    key: String,
}

#[derive(Deserialize)]
struct RawSearch {
    #[serde(rename = "numFound")]
    num_found: usize,
    #[serde(default)]
    docs: Vec<RawWorkHit>,
}

#[derive(Deserialize)]
struct RawWorkHit {
    key: String,
    title: String,
    subtitle: Option<String>,
    /// Parallel to `author_key`
    #[serde(default)]
    author_name: Vec<String>,
    #[serde(default)]
    author_key: Vec<String>,
    first_publish_year: Option<u16>,
    cover_i: Option<i64>,
    editions: Option<RawEditionHits>,
}

#[derive(Deserialize)]
struct RawEditionHits {
    #[serde(default)]
    docs: Vec<RawEditionHit>,
}

#[derive(Deserialize)]
struct RawEditionHit {
    key: String,
    title: String,
    subtitle: Option<String>,
    cover_i: Option<i64>,
    /// The 13 and 10 character forms in one array
    #[serde(default)]
    isbn: Vec<String>,
    #[serde(default)]
    publisher: Vec<String>,
    /// An array here, unlike the single string an edition record carries
    #[serde(default)]
    publish_date: Vec<String>,
}

impl From<RawWorkHit> for WorkHit {
    fn from(raw: RawWorkHit) -> WorkHit {
        // A name without a key, or a key without a name, is no use to the entry page, so a
        // mismatch in length truncates to the shorter.
        let authors = raw
            .author_key
            .iter()
            .zip(raw.author_name)
            .map(|(key, name)| AuthorHit {
                olid: olid(key),
                name,
            })
            .collect();
        WorkHit {
            olid: olid(&raw.key),
            title: raw.title,
            subtitle: raw.subtitle,
            authors,
            first_publish_year: raw.first_publish_year,
            cover_id: raw.cover_i.filter(|id| *id > 0),
            edition: raw
                .editions
                .and_then(|editions| editions.docs.into_iter().next())
                .map(EditionHit::from),
        }
    }
}

impl From<RawEditionHit> for EditionHit {
    fn from(raw: RawEditionHit) -> EditionHit {
        let (isbn_13, isbn_10) = raw.isbn.into_iter().partition(|isbn| isbn.len() == 13);
        EditionHit {
            olid: olid(&raw.key),
            title: raw.title,
            subtitle: raw.subtitle,
            cover_id: raw.cover_i.filter(|id| *id > 0),
            isbn_13,
            isbn_10,
            publishers: raw.publisher,
            publish_date: raw.publish_date.into_iter().next(),
        }
    }
}

impl From<RawEdition> for Edition {
    fn from(raw: RawEdition) -> Edition {
        Edition {
            olid: olid(&raw.key),
            title: raw.title,
            subtitle: raw.subtitle,
            authors: raw.authors.iter().map(|key| olid(&key.key)).collect(),
            contributions: raw.contributions,
            by_statement: raw.by_statement,
            publishers: raw.publishers,
            publish_date: raw.publish_date,
            isbn_10: raw.isbn_10,
            isbn_13: raw.isbn_13,
            number_of_pages: raw.number_of_pages,
            // Open Library uses -1 to mean "this record has no cover", which is not an id any
            // consumer can fetch.
            covers: raw.covers.into_iter().filter(|id| *id > 0).collect(),
            works: raw.works.iter().map(|key| olid(&key.key)).collect(),
        }
    }
}

impl From<RawAuthor> for Author {
    fn from(raw: RawAuthor) -> Author {
        Author {
            olid: olid(&raw.key),
            name: raw.name,
            personal_name: raw.personal_name,
            alternate_names: raw.alternate_names,
            birth_date: raw.birth_date,
            death_date: raw.death_date,
            remote_ids: raw.remote_ids,
            links: raw.links.into_iter().filter_map(|link| link.url).collect(),
            photos: raw.photos.into_iter().filter(|id| *id > 0).collect(),
        }
    }
}

#[cfg(all(test, feature = "fake-transport"))]
mod tests {
    use http::StatusCode;

    use super::{AuthorHit, AuthorSearchHit};
    use crate::fake::FakeTransport;
    use crate::{Client, Outcome, Priority, SearchResults, UserAgent};

    fn client() -> Client {
        let user_agent = UserAgent::new(Some("Notgnoshi@gmail.com"));
        let transport = FakeTransport::new(&user_agent).unwrap();
        Client::builder(user_agent)
            .transport(transport)
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn a_lookup_shows_up_in_the_status_and_the_call_log() {
        let client = client();

        client
            .open_library()
            .edition_by_isbn("978-0-486-25392-3", Priority::Background)
            .await
            .unwrap()
            .unwrap();

        let calls = client.call_history().calls;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].source, "Open Library");
        assert_eq!(
            calls[0].url.as_str(),
            "https://openlibrary.org/isbn/978-0-486-25392-3.json"
        );
        assert_eq!(calls[0].attempt, 1);
        assert_eq!(calls[0].outcome, Outcome::Status(StatusCode::OK));

        let status = client.status();
        assert_eq!(status.len(), 1);
        assert_eq!(status[0].source, "Open Library");
        assert_eq!(status[0].queued, 0);
        assert!(!status[0].in_flight);
        assert_eq!(status[0].paused_for, None);
    }

    #[tokio::test]
    async fn an_isbn_resolves_to_an_edition() {
        let client = client();

        let edition = client
            .open_library()
            .edition_by_isbn("978-0-486-25392-3", Priority::Interactive)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(edition.olid, "OL7636066M");
        assert_eq!(
            edition.title,
            "Bagatelles, Rondos and Other Shorter Works for Piano"
        );
        assert_eq!(edition.publishers, ["Dover Publications"]);
        assert_eq!(edition.isbn_13, ["9780486253923"]);
        assert_eq!(edition.authors, ["OL127077A"]);
        assert_eq!(edition.works, ["OL1258206W"]);
    }

    #[tokio::test]
    async fn an_olid_resolves_to_an_edition() {
        let client = client();

        let edition = client
            .open_library()
            .edition("OL7636066M", Priority::Interactive)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(edition.olid, "OL7636066M");
        assert_eq!(
            edition.title,
            "Bagatelles, Rondos and Other Shorter Works for Piano"
        );
        assert_eq!(edition.publishers, ["Dover Publications"]);
        assert_eq!(edition.isbn_13, ["9780486253923"]);
    }

    /// A valid ISMN is an identifier Open Library will never hold.
    ///
    /// Made-up ISBNs are no good as a negative case
    #[tokio::test]
    async fn an_unknown_identifier_is_not_an_error() {
        let client = client();

        let edition = client
            .open_library()
            .edition_by_isbn("9790201800011", Priority::Interactive)
            .await
            .unwrap();

        assert_eq!(edition, None);
    }

    #[tokio::test]
    async fn a_work_search_returns_hits_with_their_authors_inline() {
        let client = client();

        let page = client
            .open_library()
            .search_works("bagatelles rondos", 0, 5, Priority::Interactive)
            .await
            .unwrap();

        assert_eq!(page.hits.len(), 5);
        assert_eq!(page.total, 16);
        let hit = page
            .hits
            .iter()
            .find(|hit| hit.olid == "OL1258206W")
            .expect("the Dover printing's work");
        assert_eq!(
            hit.title,
            "Bagatelles, Rondos and Other Shorter Works for Piano"
        );
        // The names come back with the search, so the typeahead needs no author lookup
        assert_eq!(
            hit.authors,
            [AuthorHit {
                olid: "OL127077A".to_string(),
                name: "Ludwig van Beethoven".to_string(),
            }]
        );
        assert_eq!(hit.first_publish_year, Some(1987));
        assert_eq!(hit.cover_id, Some(310277));

        // Enough of the matched edition to hand straight back to edition_by_isbn
        let edition = hit.edition.as_ref().expect("a matched edition");
        assert_eq!(edition.olid, "OL7636066M");
        assert_eq!(edition.isbn_13, ["9780486253923"]);
        assert_eq!(edition.isbn_10, ["0486253929"]);
        assert_eq!(edition.publishers, ["Dover Publications"]);
        assert_eq!(edition.publish_date.as_deref(), Some("July 1, 1987"));
        assert_eq!(
            edition.title,
            "Bagatelles, Rondos and Other Shorter Works for Piano"
        );
        assert_eq!(edition.subtitle, None);
        assert_eq!(edition.cover_id, Some(310277));
    }

    #[tokio::test]
    async fn a_work_search_that_matches_nothing_is_empty() {
        let client = client();

        let page = client
            .open_library()
            .search_works("zzqx wobblegromp fnargle", 0, 5, Priority::Interactive)
            .await
            .unwrap();

        assert_eq!(
            page,
            SearchResults {
                hits: vec![],
                total: 0
            }
        );
    }

    #[tokio::test]
    async fn a_work_search_survives_search_syntax_in_its_text() {
        let page = client()
            .open_library()
            .search_works(r#"what is "art ("#, 0, 1, Priority::Interactive)
            .await
            .unwrap();

        assert_eq!(page.hits.len(), 1);
    }

    #[tokio::test]
    async fn a_work_search_pages_by_offset() {
        let client = client();
        let open_library = client.open_library();

        let first = open_library
            .search_works("bagatelles rondos", 0, 2, Priority::Interactive)
            .await
            .unwrap();
        let second = open_library
            .search_works("bagatelles rondos", 1, 1, Priority::Interactive)
            .await
            .unwrap();

        assert_eq!(second.hits, first.hits[1..]);
        assert_eq!(second.total, first.total);
    }

    #[tokio::test]
    async fn an_author_search_returns_hits_with_their_top_work() {
        let page = client()
            .open_library()
            .search_authors("clara schumann", 0, 2, Priority::Interactive)
            .await
            .unwrap();

        assert_eq!(
            page,
            SearchResults {
                hits: vec![
                    AuthorSearchHit {
                        olid: "OL364508A".to_string(),
                        name: "Clara Schumann".to_string(),
                        birth_date: Some("1819".to_string()),
                        death_date: Some("1896".to_string()),
                        work_count: Some(36),
                        top_work: Some("Correspondence".to_string()),
                    },
                    AuthorSearchHit {
                        olid: "OL5100814A".to_string(),
                        name: "Clara Schumann".to_string(),
                        birth_date: None,
                        death_date: None,
                        work_count: Some(11),
                        top_work: Some(
                            "Clara Schumann, Ein K\u{fc}nstlerleben Nach Tageb\u{fc}chern Und Briefen; Volume 3"
                                .to_string()
                        ),
                    },
                ],
                total: 10,
            }
        );
    }

    #[tokio::test]
    async fn an_olid_resolves_to_an_author() {
        let client = client();

        let author = client
            .open_library()
            .author("OL127077A", Priority::Background)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(author.olid, "OL127077A");
        assert_eq!(author.name, "Ludwig van Beethoven");
        assert_eq!(author.birth_date.as_deref(), Some("1770"));
        assert_eq!(author.remote_ids.get("wikidata").unwrap(), "Q255");
        assert_eq!(author.photos, [14418181]);
    }

    #[tokio::test]
    async fn an_author_record_lists_links() {
        let author = client()
            .open_library()
            .author("OL21093A", Priority::Background)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(
            author.links,
            ["http://en.wikipedia.org/wiki/Ambrose_Bierce"]
        );
    }

    #[tokio::test]
    async fn a_work_lists_its_editions() {
        let editions = client()
            .open_library()
            .work_editions("OL45804W", Priority::Background)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(editions.len(), 50);
        assert_eq!(editions[0].works, ["OL45804W"]);
    }
}
