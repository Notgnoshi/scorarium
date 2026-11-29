use askama::Template;
use axum::Extension;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use scorarium_engine::Engine;
use scorarium_engine::asset::AssetSource;
use scorarium_engine::entity::{AnyEntityId, Entity, EntityKind};
use scorarium_engine::library::{Library, LibraryId};
use scorarium_engine::link::{HttpUrl, LinkId};
use scorarium_engine::person::{self, Person, PersonId, derive_sort_name};
use scorarium_engine::value::{NonBlank, Year};
use serde::Deserialize;

use crate::auth::{Session, Viewer};
use crate::error::Result;
use crate::forms::FormBody;
use crate::page::library::{entity, view};
use crate::page::{Base, Crumb, form_error};
use crate::proposal::ProposalStates;
use crate::redirect::{Back, BackQuery};
use crate::widget::confirm::{Confirm, count};
use crate::widget::edit_actions::{EditActions, EditMode};
use crate::widget::edit_heading::EditHeading;
use crate::widget::header::Header;
use crate::widget::links_input::{FindMatch, LinkCandidates, LinksForm, LinksInput};
use crate::widget::list::Edits;
use crate::widget::picture_input::{PictureCandidates, PictureEdit, PictureForm, PictureInput};
use crate::widget::refusals::Refusals;
use crate::widget::review_queue::EnrichmentCell;
use crate::widget::value_candidates::ValueCandidates;
use crate::{Settings, proposal};

#[derive(Deserialize)]
pub(crate) struct Form {
    name: String,
    sort_name: String,
    birth_year: String,
    death_year: String,
}

struct Posted {
    form: Form,
    picture: PictureForm,
    links: LinksForm,
    states: ProposalStates,
}

impl Posted {
    fn read(body: &FormBody) -> Result<Posted> {
        Ok(Posted {
            form: body.read()?,
            picture: body.read()?,
            links: body.read()?,
            states: body.read()?,
        })
    }
}

struct Parsed {
    name: NonBlank,
    sort_name: NonBlank,
    birth_year: Option<Year>,
    death_year: Option<Year>,
    links: Edits<LinkId, HttpUrl>,
    picture: PictureEdit,
}

fn parse(posted: &Posted, refusals: &mut Refusals) -> Option<Parsed> {
    let form = &posted.form;
    let name = refusals.parse::<NonBlank>("name", &form.name);
    let sort_name = match form.sort_name.trim() {
        "" => name.as_ref().map(derive_sort_name),
        sort_name => refusals.check(sort_name.parse()),
    };
    let birth_year = match form.birth_year.trim() {
        "" => None,
        year => refusals.parse::<Year>("birth_year", year),
    };
    let death_year = match form.death_year.trim() {
        "" => None,
        year => refusals.parse::<Year>("death_year", year),
    };
    let links = posted.links.parse(refusals);
    let picture = posted.picture.parse(refusals);
    if !refusals.is_empty() {
        return None;
    }
    Some(Parsed {
        name: name?,
        sort_name: sort_name?,
        birth_year,
        death_year,
        links,
        picture: picture?,
    })
}

/// The candidates that the edit page draws
#[derive(Template)]
#[template(path = "api/person_candidates.html")]
pub(crate) struct Candidates {
    name: ValueCandidates,
    birth_year: ValueCandidates,
    death_year: ValueCandidates,
    links: LinkCandidates,
    pictures: PictureCandidates,
}

impl Candidates {
    pub async fn of(person: &Person, states: &ProposalStates) -> Result<Candidates> {
        let candidates = proposal::candidates(person.proposals().await?, states);
        let names = proposal::pick(&candidates, |value| match value {
            person::Proposal::Name(name) => Some(name.clone()),
            _ => None,
        });
        let name = ValueCandidates::new("name", names).also_filling("sort_name", |name| {
            name.parse::<NonBlank>().map_or_else(
                |_| String::new(),
                |name| derive_sort_name(&name).to_string(),
            )
        });
        let birth_year = ValueCandidates::new(
            "birth_year",
            proposal::pick(&candidates, |value| match value {
                person::Proposal::BirthYear(year) => Some(year.to_string()),
                _ => None,
            }),
        );
        let death_year = ValueCandidates::new(
            "death_year",
            proposal::pick(&candidates, |value| match value {
                person::Proposal::DeathYear(year) => Some(year.to_string()),
                _ => None,
            }),
        );
        let links = LinkCandidates::new(proposal::pick(&candidates, |value| match value {
            person::Proposal::Link(url) => Some(url.clone()),
            _ => None,
        }));
        let pictures = PictureCandidates::new(proposal::pick(&candidates, |value| match value {
            person::Proposal::Profile(url) => Some(url.clone()),
            _ => None,
        }));
        Ok(Candidates {
            name,
            birth_year,
            death_year,
            links,
            pictures,
        })
    }
}

#[derive(Template)]
#[template(path = "page/library/person_edit.html")]
struct Edit {
    base: Base,
    picture: PictureInput,
    library: LibraryId,
    id: PersonId,
    heading: EditHeading,
    actions: EditActions,
    name: String,
    name_candidates: ValueCandidates,
    sort_name: String,
    birth_year: String,
    birth_year_candidates: ValueCandidates,
    death_year: String,
    death_year_candidates: ValueCandidates,
    links: LinksInput,
    back: Back,
    refusals: Refusals,
}

#[allow(clippy::too_many_arguments)]
async fn render(
    engine: &Engine,
    header: Header,
    library: &Library,
    person: &Person,
    posted: Posted,
    files_allowed: bool,
    back: Back,
    refusals: Refusals,
) -> Result<Response> {
    let parents = vec![
        Crumb::new("Libraries", "/"),
        Crumb::new(library.name(), format!("/library/{}", library.id())),
    ];
    let draft = person.is_draft();
    let form = posted.form;
    let Candidates {
        name: name_candidates,
        birth_year: birth_year_candidates,
        death_year: death_year_candidates,
        links: link_candidates,
        pictures,
    } = Candidates::of(person, &posted.states).await?;
    let page = Edit {
        picture: PictureInput::profile(person, files_allowed, pictures).resubmitted(
            engine,
            &posted.picture,
            &refusals,
        ),
        base: Base::new(header, person.name(), parents),
        heading: EditHeading {
            title: person.name().to_owned(),
            draft,
            enrichment: Some(EnrichmentCell::new(
                AnyEntityId::Person(person.id()),
                person.enrichment().map(|e| e.status()),
            )),
            enrich: Some(format!(
                "/library/{}/person/{}/enrich{}",
                library.id(),
                person.id(),
                back.query()
            )),
        },
        actions: EditActions {
            mode: if draft {
                EditMode::Draft
            } else {
                EditMode::Committed
            },
            cancel: back.path().to_owned(),
            reject_remaining: Some(posted.states.rejects_remaining()),
            delete: Confirm {
                id: "delete".to_owned(),
                title: if draft {
                    format!("Discard {}?", person.name())
                } else {
                    format!("Delete {}?", person.name())
                },
                message: format!(
                    "They will be removed from {} and {}.",
                    count(person.publications().await?.len(), "publication"),
                    count(person.works().await?.len(), "work")
                ),
                also_deleted: vec![],
                action: if draft {
                    "Discard draft"
                } else {
                    "Delete person"
                },
                url: format!(
                    "/library/{}/person/{}/delete{}",
                    library.id(),
                    person.id(),
                    back.query()
                ),
                target: None,
                fields: vec![],
            },
        },
        library: library.id(),
        id: person.id(),
        name: form.name,
        name_candidates,
        sort_name: form.sort_name,
        birth_year: form.birth_year,
        birth_year_candidates,
        death_year: form.death_year,
        death_year_candidates,
        links: LinksInput::new(
            &posted.links,
            person.links(),
            &refusals,
            link_candidates,
            Some(FindMatch {
                kind: EntityKind::Person,
                text: "name",
            }),
        ),
        back,
        refusals,
    };
    let status = if page.refusals.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    };
    Ok((status, Html(page.render()?)).into_response())
}

pub async fn get(
    _session: Session,
    State(engine): State<Engine>,
    Extension(settings): Extension<Settings>,
    header: Header,
    Path((library, person)): Path<(String, String)>,
    Query(query): Query<BackQuery>,
) -> Result<Response> {
    let library = view::load(&engine, &library).await?;
    let person: Person = entity::load(&engine, library.id(), &person, &Viewer::LoggedIn).await?;
    let form = Form {
        name: person.name().to_owned(),
        sort_name: person.sort_name().to_owned(),
        birth_year: person
            .birth_year()
            .map(|year| year.to_string())
            .unwrap_or_default(),
        death_year: person
            .death_year()
            .map(|year| year.to_string())
            .unwrap_or_default(),
    };
    let posted = Posted {
        form,
        picture: PictureForm::default(),
        links: LinksForm::from(person.links()),
        states: ProposalStates::default(),
    };
    let back = Back::new(
        query,
        format!("/library/{}/person/{}", library.id(), person.id()),
    );
    render(
        &engine,
        header,
        &library,
        &person,
        posted,
        settings.files_allowed(&engine),
        back,
        Refusals::default(),
    )
    .await
}

/// Apply the submitted form to `person`
async fn save(
    person: &mut Person,
    posted: &mut Posted,
    parsed: Parsed,
) -> scorarium_engine::Result<()> {
    person.rename(parsed.name, parsed.sort_name).await?;
    person.set_birth_year(parsed.birth_year).await?;
    person.set_death_year(parsed.death_year).await?;
    // Removals run first so that removing a link and adding it back leaves it present.
    for link in parsed.links.remove {
        person.remove_link(link).await?;
    }
    for url in parsed.links.add {
        person.add_link(url).await?;
    }
    posted.links = LinksForm::from(person.links());
    // The picture is saved last, because the engine refuses a file that is not an image only as it
    // stores the file, and by then the name and links that the person typed are already saved.
    match parsed.picture {
        PictureEdit::Store(id) => person.set_profile(AssetSource::Staged(id)).await?,
        PictureEdit::Clear => person.clear_profile().await?,
        PictureEdit::Keep => {}
    }
    posted.states.apply(person).await?;
    Ok(())
}

/// Save the form and answer
///
/// A refusal is shown in the form.
pub async fn post(
    _session: Session,
    State(engine): State<Engine>,
    Extension(settings): Extension<Settings>,
    header: Header,
    Path(path): Path<(String, String)>,
    Query(query): Query<BackQuery>,
    body: FormBody,
) -> Result<Response> {
    submit(engine, settings, header, path, query, body, false).await
}

pub async fn enrich(
    _session: Session,
    State(engine): State<Engine>,
    Extension(settings): Extension<Settings>,
    header: Header,
    Path(path): Path<(String, String)>,
    Query(query): Query<BackQuery>,
    body: FormBody,
) -> Result<Response> {
    submit(engine, settings, header, path, query, body, true).await
}

async fn submit(
    engine: Engine,
    settings: Settings,
    header: Header,
    (library, person): (String, String),
    query: BackQuery,
    body: FormBody,
    enrich: bool,
) -> Result<Response> {
    let mut posted = Posted::read(&body)?;
    let library = view::load(&engine, &library).await?;
    let mut person: Person =
        entity::load(&engine, library.id(), &person, &Viewer::LoggedIn).await?;
    let back = Back::new(
        query,
        format!("/library/{}/person/{}", library.id(), person.id()),
    );
    let mut refusals = Refusals::default();
    if let Some(parsed) = parse(&posted, &mut refusals) {
        match save(&mut person, &mut posted, parsed).await {
            Ok(()) if enrich => {
                person.enrich().await?;
                let edit = format!(
                    "/library/{}/person/{}/edit{}",
                    library.id(),
                    person.id(),
                    back.query()
                );
                return Ok(Redirect::to(&edit).into_response());
            }
            Ok(()) => {
                return Ok(Redirect::to(back.path_after_save()).into_response());
            }
            Err(e) => {
                let (_, message) = form_error(e)?;
                refusals.refuse(message);
            }
        }
    }
    render(
        &engine,
        header,
        &library,
        &person,
        posted,
        settings.files_allowed(&engine),
        back,
        refusals,
    )
    .await
}

pub async fn delete(
    _session: Session,
    State(engine): State<Engine>,
    Path((library, person)): Path<(String, String)>,
    Query(query): Query<BackQuery>,
) -> Result<Redirect> {
    let library = view::load(&engine, &library).await?;
    let person: Person = entity::load(&engine, library.id(), &person, &Viewer::LoggedIn).await?;
    let gone = format!("/library/{}/person/{}", library.id(), person.id());
    person.delete().await?;
    let back = Back::new(query, format!("/library/{}", library.id()));
    Ok(Redirect::to(back.path_outside(&gone)))
}
