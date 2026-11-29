use askama::Template;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use scorarium_engine::Engine;

use crate::auth::{self, Viewer};
use crate::error::Error;
use crate::widget::typeahead::Typeahead;

/// The navbar at the top of every page
#[derive(Debug, Default, Template)]
#[template(path = "widget/header.html")]
pub struct Header {
    demo: bool,
    logged_in: bool,
    login_url: String,
    review_count: usize,
    pub query: String,
}

impl FromRequestParts<Engine> for Header {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, engine: &Engine) -> Result<Self, Error> {
        let Ok(viewer) = Viewer::from_request_parts(parts, engine).await;
        let logged_in = viewer.is_logged_in();
        let review_count = if logged_in {
            engine.review_count().await?
        } else {
            0
        };
        Ok(Header {
            demo: engine.is_demo(),
            logged_in,
            login_url: auth::login_url(&parts.method, &parts.uri),
            review_count,
            query: String::new(),
        })
    }
}

impl Header {
    /// The navbar search box, echoing the results page's query
    fn search_box(&self) -> Typeahead {
        Typeahead {
            id: "q".to_owned(),
            name: "q".to_owned(),
            urls: vec!["/api/search".to_owned()],
            placeholder: "Search...".to_owned(),
            value: self.query.clone(),
            picked: None,
            pick_required: None,
            refusal: None,
            attrs: Vec::new(),
        }
    }
}

impl askama::filters::HtmlSafe for Header {}
