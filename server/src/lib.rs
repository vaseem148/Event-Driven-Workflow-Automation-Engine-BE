//! Barid's server: workflows, runs and their journal, for many offices that never see each other.

pub mod app;
pub mod desk;
pub mod door;
pub mod fault;
pub mod flows;
pub mod hooks;
pub mod keys;
pub mod live;
pub mod office;
pub mod out;
pub mod runs;
pub mod store;
pub mod town;

use std::time::Duration;

use axum::{
    Router,
    http::{HeaderValue, Method, Response, StatusCode, header},
    routing::get,
};
use tower_http::{
    compression::CompressionLayer,
    cors::{AllowOrigin, CorsLayer},
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
};

use app::Shared;

/// The engine also runs in the browser, as WebAssembly.
const POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
                      img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'";

pub fn router(app: Shared) -> Router {
    let origins: Vec<HeaderValue> = app.config.web_origins.iter().filter_map(|o| o.parse().ok()).collect();
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE])
        .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
        .max_age(Duration::from_secs(3_600));
    let fixed = |name, value| SetResponseHeaderLayer::if_not_present(name, HeaderValue::from_static(value));
    let mut router = Router::new()
        .merge(door::routes())
        .merge(desk::routes())
        .merge(flows::routes())
        .merge(runs::routes())
        .merge(hooks::routes())
        .merge(town::routes())
        .merge(keys::routes())
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/{*rest}", get(|| async { StatusCode::NOT_FOUND }))
        .with_state(app.clone())
        .layer(CompressionLayer::new())
        // Outside of the compression, which would wait for enough to compress.
        .merge(Router::new().route("/api/live", get(live::live)).with_state(app.clone()));
    if let Some(dir) = &app.config.web_dir {
        let keep = |value| {
            let found = move |r: &Response<_>| r.status().is_success().then(|| HeaderValue::from_static(value));
            SetResponseHeaderLayer::if_not_present(header::CACHE_CONTROL, found)
        };
        // The names of these files change with what is in them. Every other address is a page of the web app, which finds
        // its way by itself.
        let assets = ServeDir::new(dir.join("assets")).precompressed_gzip();
        let pages = ServeDir::new(dir).precompressed_gzip().fallback(ServeFile::new(dir.join("index.html")));
        let web = Router::new()
            .nest("/assets", Router::new().fallback_service(assets).layer(keep("public, max-age=31536000, immutable")))
            .fallback_service(Router::new().fallback_service(pages).layer(keep("no-cache")))
            .layer(CompressionLayer::new());
        router = router.fallback_service(web);
    }
    router
        .layer(cors)
        .layer(fixed(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(fixed(header::REFERRER_POLICY, "no-referrer"))
        .layer(fixed(header::CONTENT_SECURITY_POLICY, POLICY))
}
