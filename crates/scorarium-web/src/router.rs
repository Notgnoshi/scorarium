use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router, middleware};
use scorarium_engine::Engine;
use scorarium_engine::asset::MAX_ASSET_SIZE;
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, MakeSpan, OnResponse, TraceLayer};
use tracing::{Level, Span};

use crate::{api, assets, error, page};

/// The name of the cookie that carries the session token
pub const SESSION_COOKIE: &str = "session";

/// Server settings
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Send the session cookie only over HTTPS
    pub secure_cookies: bool,
    /// Let anonymous demo visitors upload files
    pub demo_files: bool,
}

impl Settings {
    /// Decide whether a visitor may store files on `engine`
    pub fn files_allowed(self, engine: &Engine) -> bool {
        !engine.is_demo() || self.demo_files
    }
}

pub fn router(engine: Engine, settings: Settings) -> Router {
    let trace = TraceLayer::new_for_http()
        .make_span_with(|request: &Request| {
            // Suppress spammy logs that receive requests at a higher rate
            let path = request.uri().path();
            let spammy = matches!(
                path,
                "/api/review" | "/api/search" | "/api/import/candidates"
            ) || (path.starts_with("/api/library/") && path.contains("/suggest/"))
                || (path.starts_with("/api/review/") && path.ends_with("/proposals"));
            let level = if spammy { Level::TRACE } else { Level::DEBUG };
            DefaultMakeSpan::new().level(level).make_span(request)
        })
        // Otherwise, log the request as normal
        .on_response(|response: &Response, latency: Duration, span: &Span| {
            if let Some(metadata) = span.metadata() {
                DefaultOnResponse::new()
                    .level(*metadata.level())
                    .on_response(response, latency, span);
            }
        })
        .on_request(())
        .on_eos(())
        .on_failure(());
    Router::new()
        .route("/", get(page::index::get))
        .route("/library", post(page::index::post))
        .route("/library/{id}", get(page::library::view::get))
        .route(
            "/library/{id}/export/{level}",
            get(page::library::export::get),
        )
        .route(
            "/library/{id}/publication/{publication}",
            get(page::library::publication::get),
        )
        .route(
            "/library/{id}/publication/{publication}/edit",
            get(page::library::publication_edit::get).post(page::library::publication_edit::post),
        )
        .route(
            "/library/{id}/publication/{publication}/commit",
            post(page::library::publication_edit::commit),
        )
        .route(
            "/library/{id}/publication/{publication}/enrich",
            post(page::library::publication_edit::enrich),
        )
        .route(
            "/library/{id}/publication/{publication}/delete",
            post(page::library::publication_edit::delete),
        )
        .route(
            "/library/{id}/publication/{publication}/cover",
            get(page::library::file::cover),
        )
        .route(
            "/library/{id}/publication/{publication}/holding/{holding}",
            get(page::library::file::holding),
        )
        .route(
            "/library/{id}/publication/{publication}/holding/{holding}/lend",
            post(page::library::loan::lend),
        )
        .route(
            "/library/{id}/publication/{publication}/holding/{holding}/return",
            post(page::library::loan::mark_returned),
        )
        .route("/library/{id}/work/{work}", get(page::library::work::get))
        .route(
            "/library/{id}/work/{work}/edit",
            get(page::library::work_edit::get).post(page::library::work_edit::post),
        )
        .route(
            "/library/{id}/work/{work}/enrich",
            post(page::library::work_edit::enrich),
        )
        .route(
            "/library/{id}/work/{work}/delete",
            post(page::library::work_edit::delete),
        )
        .route(
            "/library/{id}/person/{person}",
            get(page::library::person::get),
        )
        .route(
            "/library/{id}/person/{person}/profile",
            get(page::library::file::profile),
        )
        .route(
            "/library/{id}/person/{person}/edit",
            get(page::library::person_edit::get).post(page::library::person_edit::post),
        )
        .route(
            "/library/{id}/person/{person}/enrich",
            post(page::library::person_edit::enrich),
        )
        .route(
            "/library/{id}/person/{person}/delete",
            post(page::library::person_edit::delete),
        )
        .route("/library/{id}/people", get(page::library::people::get))
        .route(
            "/library/{id}/people/{role}",
            get(page::library::people::get),
        )
        .route("/library/{id}/tags", get(page::library::tags::get))
        .route("/library/{id}/tag/{tag}", get(page::library::tag::get))
        .route(
            "/library/{id}/edit",
            get(page::library::edit::get).post(page::library::edit::post),
        )
        .route("/library/{id}/delete", post(page::library::edit::delete))
        .route(
            "/library/{id}/import",
            get(page::library::import::get).post(page::library::import::post),
        )
        .route("/review", get(page::review::get))
        .route("/search", get(page::search::get))
        .route("/login", get(page::login::get).post(page::login::post))
        .route("/logout", post(page::logout::post))
        .route("/settings", get(page::settings::get))
        .route(
            "/settings/password",
            get(page::password::get).post(page::password::post),
        )
        .route("/settings/demo/reset", post(page::settings::reset_demo))
        .route("/settings/audit", get(page::audit::get))
        .route("/settings/catalog", get(page::catalog::get))
        .route("/settings/duplicates", get(page::duplicates::get))
        .route("/settings/export", get(page::export::get))
        .route("/settings/loans", get(page::loans::get))
        .route("/assets/{name}", get(assets::get))
        .fallback(error::not_found)
        .method_not_allowed_fallback(error::method_not_allowed)
        .layer(middleware::from_fn_with_state(
            engine.clone(),
            error::render,
        ))
        // API routes render errors as fragments for htmx to swap in.
        .nest(
            "/api",
            Router::new()
                .route("/search", get(api::search::get))
                .route("/import/candidates", get(api::import::candidates))
                .route("/match/{kind}/dialog", get(api::find_match::dialog))
                .route("/match/{kind}/results", get(api::find_match::results))
                .route("/library/{id}/suggest/{field}", get(api::suggest::get))
                .route(
                    "/library/{id}/publication/{publication}/contents/sequence/dialog",
                    post(api::contents::sequence_dialog),
                )
                .route(
                    "/library/{id}/publication/{publication}/contents/sequence",
                    post(api::contents::sequence),
                )
                .route(
                    "/library/{id}/publication/{publication}/covers",
                    post(api::covers::search),
                )
                .route(
                    "/stage",
                    post(api::stage::post).layer(DefaultBodyLimit::max(MAX_ASSET_SIZE as usize)),
                )
                .route("/stage/{staged}", get(api::stage::get))
                .route("/stage/{staged}/discard", post(api::stage::discard))
                .route("/review", get(api::review::get))
                .route("/review/{kind}/{entity}/cancel", post(api::review::cancel))
                .route("/review/{kind}/{entity}/retry", post(api::review::retry))
                .route(
                    "/review/{kind}/{entity}/proposals",
                    get(api::review::proposals),
                )
                .route(
                    "/review/{kind}/{entity}/discard",
                    post(api::review::discard),
                )
                .fallback(|| async { StatusCode::NOT_FOUND })
                .layer(middleware::from_fn(error::render_fragment)),
        )
        .layer(trace)
        .layer(Extension(settings))
        .with_state(engine)
}
