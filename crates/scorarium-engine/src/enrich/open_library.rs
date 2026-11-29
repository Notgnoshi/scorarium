use std::fmt;

use scorarium_client::open_library::{Author, Edition, cover_url, photo_url};
use scorarium_client::{Priority, Source};

use crate::contributor::Role;
use crate::enrich::SubTaskQueue;
use crate::entity::{AnyEntityId, Entity, EntityKind};
use crate::fuzzy::normalize;
use crate::link::{ExternalRecord, HttpUrl, LinkKind};
use crate::person::{self, NewPerson, Person, PersonId};
use crate::publication::{Identifier, IdentifierKind, Proposal, Publication, PublicationId};
use crate::value::{Classification, NonBlank, Year};
use crate::{Engine, Error, Result};

/// How to ask Open Library for information on an edition
#[derive(Debug)]
pub(crate) enum EditionKey {
    Olid(String),
    Isbn(Identifier),
}

impl EditionKey {
    /// List the key of every Open Library link of `publication`, followed by every ISBN
    pub(crate) fn all(publication: &Publication) -> Vec<EditionKey> {
        let olids = publication.links().iter().filter_map(|link| {
            link.record
                .as_ref()
                .filter(|record| record.kind() == LinkKind::OpenLibrary)
                .map(|record| EditionKey::Olid(record.id().to_string()))
        });
        let isbns = publication
            .identifiers()
            .iter()
            .filter(|identifier| identifier.kind() == IdentifierKind::Isbn)
            .cloned()
            .map(EditionKey::Isbn);
        olids.chain(isbns).collect()
    }

    /// Log that Open Library holds no edition under the key
    fn log_not_found(&self) {
        match self {
            EditionKey::Olid(_) => tracing::info!("no {self}"),
            EditionKey::Isbn(_) => tracing::info!("no edition with {self}"),
        }
    }

    /// Look up the edition that the key addresses
    async fn fetch(&self, engine: &Engine) -> Result<Option<Edition>> {
        let open_library = engine.client().open_library();
        let edition = match self {
            EditionKey::Olid(olid) => open_library.edition(olid, Priority::Background).await?,
            EditionKey::Isbn(isbn) => {
                open_library
                    .edition_by_isbn(isbn.as_str(), Priority::Background)
                    .await?
            }
        };
        Ok(edition)
    }
}

impl fmt::Display for EditionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditionKey::Olid(olid) => write!(f, "edition {olid}"),
            EditionKey::Isbn(isbn) => write!(f, "ISBN {isbn}"),
        }
    }
}

/// Join the names of proposal fields, listing each run of the same field once
fn field_list(mut fields: Vec<&'static str>) -> String {
    fields.dedup();
    fields.join(", ")
}

/// Start Open Library enrichment from the edition `key`
pub(crate) async fn edition(
    engine: Engine,
    publication: PublicationId,
    key: EditionKey,
    queue: SubTaskQueue,
) -> Result<()> {
    if queue.is_cancelled() {
        return Ok(());
    }
    tracing::debug!("looking up {key}");
    let Some(edition) = key.fetch(&engine).await? else {
        // A 404 is a definite answer, so there is nothing to propose.
        key.log_not_found();
        return Ok(());
    };
    let Some(publication) = Publication::load(&engine, publication).await? else {
        engine.forget_enrichment(AnyEntityId::Publication(publication));
        return Ok(());
    };

    let mut proposals = vec![Proposal::Title(edition.title.clone())];
    proposals.extend(edition.subtitle.clone().map(Proposal::Subtitle));
    proposals.extend(
        edition
            .publishers
            .iter()
            .map(|p| Proposal::Publisher(p.clone())),
    );
    if let Some(year) = edition.publish_date.as_deref().and_then(year) {
        proposals.push(Proposal::Year(year));
    }
    for raw in edition.isbn_13.iter().chain(&edition.isbn_10) {
        match Identifier::new(IdentifierKind::Isbn, raw) {
            Ok(identifier) => proposals.push(Proposal::Identifier(identifier)),
            Err(error) => tracing::error!(
                "Open Library edition {}: ISBN {raw:?}: {error}",
                edition.olid
            ),
        }
    }
    proposals.push(Proposal::Link(edition.url().parse()?));
    // A cover stored on disk cannot be compared to a URL, so we only make cover proposals if
    // there's no existing cover.
    if publication.cover().is_none() {
        for id in &edition.covers {
            proposals.push(Proposal::Cover(cover_url(*id).try_into()?));
        }
    }

    let (mut proposed, mut held) = (Vec::new(), Vec::new());
    for proposal in proposals {
        if queue.is_cancelled() {
            return Ok(());
        }
        let field = proposal.field();
        match publication.propose(Source::OpenLibrary, proposal).await {
            Ok(Some(_)) => proposed.push(field),
            Ok(None) => held.push(field),
            // A retry cannot fix a value the engine rejects as invalid
            Err(Error::InvalidValue(reason)) => {
                tracing::error!("Open Library edition {} invalid: {reason}", edition.olid);
            }
            Err(error) => return Err(error),
        }
    }
    if let Some(classification) = classify(&edition, publication.identifiers()) {
        if queue.is_cancelled() {
            return Ok(());
        }
        if publication.classify_if_unset(classification).await? {
            tracing::debug!("edition {}: classified as {classification}", edition.olid);
        }
    }
    let mut clauses = Vec::new();
    if !proposed.is_empty() {
        clauses.push(format!("proposed {}", field_list(proposed)));
    }
    if !held.is_empty() {
        clauses.push(format!("already held {}", field_list(held)));
    }
    match edition.authors.len() {
        0 => {}
        1 => clauses.push("1 author to look up".to_string()),
        n => clauses.push(format!("{n} authors to look up")),
    }
    tracing::info!("edition {}: {}", edition.olid, clauses.join("; "));
    for olid in edition.authors {
        queue.enqueue(author(
            engine.clone(),
            publication.id(),
            olid,
            queue.clone(),
        ));
    }
    Ok(())
}

/// Publishers that print only sheet music, as normalized phrases
///
/// Dover is deliberately absent because it publishes both music and prose.
const MUSIC_PUBLISHERS: [&str; 12] = [
    "schirmer",
    "alfred music",
    "alfred publishing",
    "kalmus",
    "boosey hawkes",
    "faber music",
    "schott",
    "henle",
    "barenreiter",
    "peters",
    "breitkopf",
    "hal leonard",
];

/// Musical forms and instruments that mark a title as sheet music, as normalized words
///
/// Some prose titles contain these, but scores use them far more often
const MUSIC_TERMS: [&str; 41] = [
    "sonata",
    "sonatas",
    "etude",
    "etudes",
    "nocturne",
    "nocturnes",
    "prelude",
    "preludes",
    "fugue",
    "fugues",
    "concerto",
    "concertos",
    "symphony",
    "symphonies",
    "quartet",
    "quartets",
    "bagatelle",
    "bagatelles",
    "rondo",
    "rondos",
    "waltz",
    "waltzes",
    "mazurka",
    "mazurkas",
    "polonaise",
    "polonaises",
    "scherzo",
    "scherzi",
    "cantata",
    "cantatas",
    "piano",
    "violin",
    "viola",
    "cello",
    "guitar",
    "flute",
    "clarinet",
    "oboe",
    "organ",
    "harp",
    "clavier",
];

/// Catalog abbreviations that mark a title as sheet music when a number follows, as normalized words
const CATALOG_PREFIXES: [&str; 7] = ["op", "opus", "bwv", "k", "kv", "hob", "d"];

/// Guess whether the edition is sheet music
fn classify(edition: &Edition, identifiers: &[Identifier]) -> Option<Classification> {
    let ismn = identifiers
        .iter()
        .any(|identifier| identifier.kind() == IdentifierKind::Ismn);
    let publisher = edition.publishers.iter().any(|publisher| {
        let publisher = normalize(publisher);
        MUSIC_PUBLISHERS
            .iter()
            .any(|house| contains_phrase(&publisher, house))
    });
    let title = normalize(&format!(
        "{} {}",
        edition.title,
        edition.subtitle.as_deref().unwrap_or_default()
    ));
    let words: Vec<&str> = title.split(' ').collect();
    let term = words.iter().any(|word| MUSIC_TERMS.contains(word));
    // Normalizing "Op. 27" and "K.331" yields the prefix and the number as separate words.
    let catalog = words.windows(2).any(|pair| {
        CATALOG_PREFIXES.contains(&pair[0]) && pair[1].starts_with(|c: char| c.is_ascii_digit())
    });
    (ismn || publisher || term || catalog).then_some(Classification::Music)
}

/// Whether the words of `needle` occur consecutively in `haystack`, both already normalized
fn contains_phrase(haystack: &str, needle: &str) -> bool {
    let needle: Vec<&str> = needle.split(' ').collect();
    haystack
        .split(' ')
        .collect::<Vec<_>>()
        .windows(needle.len())
        .any(|run| run == needle)
}

/// Map Open Library's API ID keys to scorarium's [LinkKind] enum
const AUTHOR_IDS: [(&str, LinkKind); 10] = [
    ("wikidata", LinkKind::Wikidata),
    ("viaf", LinkKind::Viaf),
    ("isni", LinkKind::Isni),
    ("gnd", LinkKind::Gnd),
    ("lc_naf", LinkKind::Loc),
    ("musicbrainz", LinkKind::MusicBrainz),
    ("goodreads", LinkKind::Goodreads),
    ("librarything", LinkKind::LibraryThing),
    ("project_gutenberg", LinkKind::Gutenberg),
    ("librivox", LinkKind::Librivox),
];

/// Look up Open Library's author record for `olid` for enrichment proposals
pub(crate) async fn author(
    engine: Engine,
    publication: PublicationId,
    olid: String,
    queue: SubTaskQueue,
) -> Result<()> {
    if queue.is_cancelled() {
        return Ok(());
    }
    tracing::debug!("looking up author {olid}");
    let Some(record) = engine
        .client()
        .open_library()
        .author(&olid, Priority::Background)
        .await?
    else {
        tracing::info!("no author {olid}");
        return Ok(());
    };
    let Some(publication) = Publication::load(&engine, publication).await? else {
        engine.forget_enrichment(AnyEntityId::Publication(publication));
        return Ok(());
    };

    let this = ExternalRecord::new(LinkKind::OpenLibrary, &olid);
    let mut matches = person::find_by_record(&engine, publication.library(), &this).await?;
    if matches.is_empty() {
        matches = person::find_by_name(&engine, publication.library(), &record.name).await?;
        // A namesake linked to a different Open Library author is a different person.
        matches.retain(|person| {
            !person.links().iter().any(|link| {
                link.record
                    .as_ref()
                    .is_some_and(|other| other.kind() == LinkKind::OpenLibrary && *other != this)
            })
        });
    }

    if queue.is_cancelled() {
        return Ok(());
    }
    let author: Role = "author".parse().expect("a literal role");
    let (person, outcome) = match best_match(matches) {
        Some(person) => {
            let proposal = Proposal::Contributor {
                person: person.clone(),
                role: author,
            };
            publication.propose(Source::OpenLibrary, proposal).await?;
            let outcome = format!("matched person {}", person.id());
            (person, outcome)
        }
        None => {
            let name = match record.name.parse::<NonBlank>() {
                Ok(name) => name,
                Err(error) => {
                    tracing::error!("Open Library author {olid} invalid: {error}");
                    return Ok(());
                }
            };
            let person = NewPerson::new(name)
                .birth_year(record.birth_date.as_deref().and_then(year))
                .death_year(record.death_date.as_deref().and_then(year))
                .links(author_links(&record));
            let person = publication
                .propose_new_contributor(Source::OpenLibrary, person, &author)
                .await?;
            let outcome = format!("created draft person {}", person.id());
            (person, outcome)
        }
    };
    // A match is not proof of identity, so the user decides.
    let proposed = propose_author_facts(&person, &record, &queue).await?;
    if proposed.is_empty() {
        tracing::info!("author {olid} \"{}\": {outcome}", record.name);
    } else {
        tracing::info!(
            "author {olid} \"{}\": {outcome}; proposed {}",
            record.name,
            field_list(proposed)
        );
    }
    Ok(())
}

/// Propose facts from the Open Library author `olid` for `person`
pub(crate) async fn person(
    engine: Engine,
    person: PersonId,
    olid: String,
    queue: SubTaskQueue,
) -> Result<()> {
    if queue.is_cancelled() {
        return Ok(());
    }
    tracing::debug!("looking up author {olid}");
    let Some(record) = engine
        .client()
        .open_library()
        .author(&olid, Priority::Background)
        .await?
    else {
        tracing::info!("no author {olid}");
        return Ok(());
    };
    let Some(person) = Person::load(&engine, person).await? else {
        engine.forget_enrichment(AnyEntityId::Person(person));
        return Ok(());
    };
    let proposed = propose_author_facts(&person, &record, &queue).await?;
    if proposed.is_empty() {
        tracing::info!("author {olid}: nothing to propose");
    } else {
        tracing::info!("author {olid}: proposed {}", field_list(proposed));
    }
    Ok(())
}

/// The Open Library URL of `record`, followed by its URLs in other authorities
fn author_links(record: &Author) -> Vec<HttpUrl> {
    let mut records = vec![ExternalRecord::new(LinkKind::OpenLibrary, &record.olid)];
    for (key, kind) in AUTHOR_IDS {
        if let Some(id) = record.remote_ids.get(key) {
            records.push(ExternalRecord::new(kind, id));
        }
    }
    records
        .iter()
        .filter_map(|external| external.url(EntityKind::Person))
        .collect()
}

/// Propose the links, life years, and pictures of the Open Library author `record` for `person`
///
/// Return the fields of the proposals made.
async fn propose_author_facts(
    person: &Person,
    record: &Author,
    queue: &SubTaskQueue,
) -> Result<Vec<&'static str>> {
    let mut proposals: Vec<person::Proposal> = author_links(record)
        .into_iter()
        .map(person::Proposal::Link)
        .collect();
    if let Some(year) = record.birth_date.as_deref().and_then(year) {
        proposals.push(person::Proposal::BirthYear(year));
    }
    if let Some(year) = record.death_date.as_deref().and_then(year) {
        proposals.push(person::Proposal::DeathYear(year));
    }
    if person.profile().is_none() {
        for id in &record.photos {
            proposals.push(person::Proposal::Profile(photo_url(*id).try_into()?));
        }
    }
    let mut proposed = Vec::new();
    for proposal in proposals {
        if queue.is_cancelled() {
            return Ok(proposed);
        }
        let field = proposal.field();
        match person.propose(Source::OpenLibrary, proposal).await {
            Ok(Some(_)) => proposed.push(field),
            Ok(None) => {}
            // A retry cannot fix a value the engine rejects as invalid
            Err(Error::InvalidValue(reason)) => {
                tracing::error!("Open Library author {} invalid: {reason}", record.olid)
            }
            Err(error) => return Err(error),
        }
    }
    Ok(proposed)
}

/// Propose covers from the other editions of the work that the edition `key` belongs to
pub(crate) async fn covers(
    engine: Engine,
    publication: PublicationId,
    key: EditionKey,
    queue: SubTaskQueue,
) -> Result<()> {
    if queue.is_cancelled() {
        return Ok(());
    }
    let Some(edition) = key.fetch(&engine).await? else {
        key.log_not_found();
        return Ok(());
    };
    let Some(work) = edition.works.first() else {
        tracing::info!("edition {} belongs to no work", edition.olid);
        return Ok(());
    };
    let editions = engine
        .client()
        .open_library()
        .work_editions(work, Priority::Background)
        .await?
        .unwrap_or_default();
    let Some(publication) = Publication::load(&engine, publication).await? else {
        engine.forget_enrichment(AnyEntityId::Publication(publication));
        return Ok(());
    };
    let mut proposed = 0;
    for id in editions.iter().flat_map(|edition| &edition.covers) {
        if proposed == 5 || queue.is_cancelled() {
            break;
        }
        let cover = Proposal::Cover(cover_url(*id).try_into()?);
        if publication
            .propose(Source::OpenLibrary, cover)
            .await?
            .is_some()
        {
            proposed += 1;
        }
    }
    match proposed {
        1 => tracing::info!("proposed 1 cover from other editions"),
        n => tracing::info!("proposed {n} covers from other editions"),
    }
    Ok(())
}

/// Choose a committed person over a draft, and among equals the lowest id
fn best_match(matches: Vec<Person>) -> Option<Person> {
    matches
        .into_iter()
        .min_by_key(|person| (person.is_draft(), person.id().get()))
}

/// The first run of exactly four ASCII digits in a free-text date
pub(crate) fn year(date: &str) -> Option<Year> {
    date.split(|c: char| !c.is_ascii_digit())
        .find(|run| run.len() == 4)
        .and_then(|run| run.parse().ok())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::enrich::EnrichmentStatus;
    use crate::entity::{self, Contributed};
    use crate::holding::NewHolding;
    use crate::publication::ImportSeed;

    fn edition_titled(title: &str, publisher: &str) -> Edition {
        Edition {
            olid: "OL1M".into(),
            title: title.into(),
            subtitle: None,
            authors: vec![],
            contributions: vec![],
            by_statement: None,
            publishers: vec![publisher.into()],
            publish_date: None,
            isbn_10: vec![],
            isbn_13: vec![],
            number_of_pages: None,
            covers: vec![],
            works: vec![],
        }
    }

    #[test]
    fn a_music_signal_classifies_and_silence_does_not() {
        let cases = [
            ("Werke", "G. Henle Verlag", Some(Classification::Music)),
            (
                "Fifty-one exercises",
                "G. Schirmer, Inc.",
                Some(Classification::Music),
            ),
            ("Sonata for Two", "Somebody", Some(Classification::Music)),
            ("Pro Git", "Apress", None),
            ("Collected Essays", "Dover Publications", None),
        ];
        for (title, publisher, expected) in cases {
            assert_eq!(
                classify(&edition_titled(title, publisher), &[]),
                expected,
                "{title} / {publisher}"
            );
        }
    }

    /// Render a proposal as "<field> <value>"
    fn describe(proposal: &entity::Proposal<Publication>) -> String {
        match &proposal.value {
            Proposal::Title(title) => format!("title {title}"),
            Proposal::Subtitle(subtitle) => format!("subtitle {subtitle}"),
            Proposal::Publisher(publisher) => format!("publisher {publisher}"),
            Proposal::Year(year) => format!("year {year}"),
            Proposal::Identifier(identifier) => format!("identifier {identifier}"),
            Proposal::Link(url) => format!("link {url}"),
            Proposal::Contributor { person, role } => {
                format!("contributor {} {role}", person.name())
            }
            Proposal::Contents(work) => format!("contents {}", work.title()),
            Proposal::Cover(url) => format!("cover {url}"),
        }
    }

    /// Render a person proposal as its URL or its year
    fn fact_of(proposal: &entity::Proposal<Person>) -> String {
        match &proposal.value {
            person::Proposal::Link(url) | person::Proposal::Profile(url) => url.to_string(),
            person::Proposal::BirthYear(year) => format!("born {year}"),
            person::Proposal::DeathYear(year) => format!("died {year}"),
            person::Proposal::Name(_) => panic!("expected a link, a picture, or a year proposal"),
        }
    }

    #[tokio::test]
    async fn a_search_proposes_the_next_five_covers() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path(), crate::test::options())
            .await
            .unwrap();
        let library = engine
            .create_library("Books".parse().unwrap(), false)
            .await
            .unwrap();
        let publication = library
            .import(
                ImportSeed::title("Fantastic Mr Fox")
                    .record(ExternalRecord::new(LinkKind::OpenLibrary, "OL27277998M")),
                NewHolding::Physical { location: None },
            )
            .await
            .unwrap();

        publication.search_covers();
        tokio::time::timeout(Duration::from_secs(5), engine.wait_for_enrichment())
            .await
            .unwrap();
        assert_eq!(publication.proposals().await.unwrap().len(), 5);

        publication.search_covers();
        tokio::time::timeout(Duration::from_secs(5), engine.wait_for_enrichment())
            .await
            .unwrap();
        let covers: Vec<String> = publication
            .proposals()
            .await
            .unwrap()
            .iter()
            .map(describe)
            .collect();
        let expected = [
            14301313, 14301314, 14301315, 14301316, 14095634, 14095635, 12583098, 12789482,
            12273050, 15154268,
        ]
        .map(|id| format!("cover https://covers.openlibrary.org/b/id/{id}-M.jpg"));
        assert_eq!(covers, expected);
    }

    #[tokio::test]
    async fn a_candidate_import_enriches_from_its_edition() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path(), crate::test::options())
            .await
            .unwrap();
        let library = engine
            .create_library("Sheet music".parse().unwrap(), false)
            .await
            .unwrap();
        let publication = library
            .import(
                ImportSeed::title("Bagatelles")
                    .record(ExternalRecord::new(LinkKind::OpenLibrary, "OL7636066M")),
                NewHolding::Physical { location: None },
            )
            .await
            .unwrap();
        publication.enrich().await.unwrap();

        tokio::time::timeout(Duration::from_secs(5), engine.wait_for_enrichment())
            .await
            .unwrap();
        let status = publication.enrichment().unwrap().status();
        assert_eq!(
            status,
            EnrichmentStatus {
                successful: 2,
                pending: 0,
                failed: 0,
                cancelled: false
            }
        );
    }

    #[tokio::test]
    async fn a_publication_enriches_from_every_record() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path(), crate::test::options())
            .await
            .unwrap();
        let library = engine
            .create_library("Sheet music".parse().unwrap(), false)
            .await
            .unwrap();
        let isbn = Identifier::new(IdentifierKind::Isbn, "978-0-486-25392-3").unwrap();
        let publication = library
            .import(
                ImportSeed::identifier(isbn)
                    .record(ExternalRecord::new(LinkKind::OpenLibrary, "OL7636066M")),
                NewHolding::Physical { location: None },
            )
            .await
            .unwrap();
        publication.enrich().await.unwrap();

        tokio::time::timeout(Duration::from_secs(5), engine.wait_for_enrichment())
            .await
            .unwrap();
        // Two edition lookups, and one author lookup from each.
        assert_eq!(
            publication.enrichment().unwrap().status(),
            EnrichmentStatus {
                successful: 4,
                pending: 0,
                failed: 0,
                cancelled: false
            }
        );
        let proposals: Vec<String> = publication
            .proposals()
            .await
            .unwrap()
            .iter()
            .map(describe)
            .collect();
        assert_eq!(
            proposals,
            [
                "title Bagatelles, Rondos and Other Shorter Works for Piano",
                "publisher Dover Publications",
                "year 1987",
                "cover https://covers.openlibrary.org/b/id/310277-M.jpg",
                "contributor Ludwig van Beethoven author",
            ]
        );
    }

    #[tokio::test]
    async fn an_isbn_import_proposes_the_edition_facts() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path(), crate::test::options())
            .await
            .unwrap();
        let library = engine
            .create_library("Sheet music".parse().unwrap(), false)
            .await
            .unwrap();
        let isbn = Identifier::new(IdentifierKind::Isbn, "978-0-486-25392-3").unwrap();
        let publication = library
            .import(
                ImportSeed::identifier(isbn),
                NewHolding::Physical { location: None },
            )
            .await
            .unwrap();
        publication.enrich().await.unwrap();

        tokio::time::timeout(Duration::from_secs(5), engine.wait_for_enrichment())
            .await
            .unwrap();
        let status = publication.enrichment().unwrap().status();
        assert_eq!(
            status,
            EnrichmentStatus {
                successful: 2,
                pending: 0,
                failed: 0,
                cancelled: false
            }
        );

        let publication = Publication::load(&engine, publication.id())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(publication.classification(), Some(Classification::Music));

        let proposals: Vec<String> = publication
            .proposals()
            .await
            .unwrap()
            .iter()
            .map(describe)
            .collect();
        assert_eq!(
            proposals,
            [
                "title Bagatelles, Rondos and Other Shorter Works for Piano",
                "publisher Dover Publications",
                "year 1987",
                "link https://openlibrary.org/books/OL7636066M",
                "cover https://covers.openlibrary.org/b/id/310277-M.jpg",
                "contributor Ludwig van Beethoven author",
            ]
        );

        let proposals = publication.proposals().await.unwrap();
        let Proposal::Contributor { person, .. } = &proposals[5].value else {
            panic!("expected a contributor proposal");
        };
        assert!(person.is_draft());
        let pictures: Vec<person::Proposal> = person
            .proposals()
            .await
            .unwrap()
            .into_iter()
            .map(|proposal| proposal.value)
            .collect();
        assert_eq!(
            pictures,
            [person::Proposal::Profile(
                "https://covers.openlibrary.org/a/id/14418181-M.jpg"
                    .parse()
                    .unwrap()
            )]
        );
        let links: Vec<String> = person
            .links()
            .iter()
            .map(|link| link.url.to_string())
            .collect();
        assert_eq!(
            links,
            [
                "https://openlibrary.org/authors/OL127077A",
                "https://www.wikidata.org/wiki/Q255",
                "https://viaf.org/viaf/32182557",
                "https://isni.org/isni/0000000121268987",
                "https://id.loc.gov/authorities/names/n79107741",
                "https://musicbrainz.org/artist/1f9df192-a621-4f54-8850-2c5373b7eac9",
                "https://www.librarything.com/author/beethovenludwigvan",
                "https://www.gutenberg.org/ebooks/author/75",
                "https://librivox.org/author/4437",
            ]
        );
        assert_eq!(person.birth_year(), Some(Year::try_from(1770).unwrap()));
        assert_eq!(person.death_year(), Some(Year::try_from(1827).unwrap()));
    }

    #[tokio::test]
    async fn an_author_already_in_the_library_is_proposed_not_duplicated() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path(), crate::test::options())
            .await
            .unwrap();
        let library = engine
            .create_library("Sheet music".parse().unwrap(), false)
            .await
            .unwrap();
        let mut sonatas = library
            .import(
                ImportSeed::title("Piano sonatas"),
                NewHolding::Physical { location: None },
            )
            .await
            .unwrap();
        let beethoven = sonatas
            .create_contributor(
                "Ludwig van Beethoven".parse().unwrap(),
                "composer".parse().unwrap(),
            )
            .await
            .unwrap();
        sonatas.commit().await.unwrap();

        let isbn = Identifier::new(IdentifierKind::Isbn, "978-0-486-25392-3").unwrap();
        let publication = library
            .import(
                ImportSeed::identifier(isbn),
                NewHolding::Physical { location: None },
            )
            .await
            .unwrap();
        publication.enrich().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), engine.wait_for_enrichment())
            .await
            .unwrap();

        let proposals = publication.proposals().await.unwrap();
        let Proposal::Contributor { person, role } = &proposals[5].value else {
            panic!("expected a contributor proposal");
        };
        assert_eq!(person.id(), beethoven.id());
        assert_eq!(role.as_str(), "author");
        assert_eq!(library.people(None).await.unwrap().len(), 1);
        let facts: Vec<String> = beethoven
            .proposals()
            .await
            .unwrap()
            .iter()
            .map(fact_of)
            .collect();
        assert_eq!(
            facts,
            [
                "https://openlibrary.org/authors/OL127077A",
                "https://www.wikidata.org/wiki/Q255",
                "https://viaf.org/viaf/32182557",
                "https://isni.org/isni/0000000121268987",
                "https://id.loc.gov/authorities/names/n79107741",
                "https://musicbrainz.org/artist/1f9df192-a621-4f54-8850-2c5373b7eac9",
                "https://www.librarything.com/author/beethovenludwigvan",
                "https://www.gutenberg.org/ebooks/author/75",
                "https://librivox.org/author/4437",
                "born 1770",
                "died 1827",
                "https://covers.openlibrary.org/a/id/14418181-M.jpg",
            ]
        );
    }

    #[tokio::test]
    async fn a_person_enriches_from_its_open_library_author() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path(), crate::test::options())
            .await
            .unwrap();
        let library = engine
            .create_library("Sheet music".parse().unwrap(), false)
            .await
            .unwrap();
        let mut sonatas = library
            .import(
                ImportSeed::title("Piano sonatas"),
                NewHolding::Physical { location: None },
            )
            .await
            .unwrap();
        let mut beethoven = sonatas
            .create_contributor(
                "Ludwig van Beethoven".parse().unwrap(),
                "composer".parse().unwrap(),
            )
            .await
            .unwrap();
        beethoven
            .add_link("https://openlibrary.org/authors/OL127077A".parse().unwrap())
            .await
            .unwrap();
        sonatas.commit().await.unwrap();

        beethoven.enrich().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), engine.wait_for_enrichment())
            .await
            .unwrap();

        assert_eq!(
            beethoven.enrichment().unwrap().status(),
            EnrichmentStatus {
                successful: 1,
                pending: 0,
                failed: 0,
                cancelled: false
            }
        );
        let facts: Vec<String> = beethoven
            .proposals()
            .await
            .unwrap()
            .iter()
            .map(fact_of)
            .collect();
        assert_eq!(
            facts,
            [
                "https://www.wikidata.org/wiki/Q255",
                "https://viaf.org/viaf/32182557",
                "https://isni.org/isni/0000000121268987",
                "https://id.loc.gov/authorities/names/n79107741",
                "https://musicbrainz.org/artist/1f9df192-a621-4f54-8850-2c5373b7eac9",
                "https://www.librarything.com/author/beethovenludwigvan",
                "https://www.gutenberg.org/ebooks/author/75",
                "https://librivox.org/author/4437",
                "born 1770",
                "died 1827",
                "https://covers.openlibrary.org/a/id/14418181-M.jpg",
            ]
        );
    }
}
