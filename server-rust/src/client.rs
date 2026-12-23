//! Serves the client, that is the files that Vite has built from `client/`.

use std::{io, path::Path};

use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use tower_http::services::{ServeDir, ServeFile};

const PAGE: &str = "index.html";

/// The names of these files change with their content.
const HASHED: [&str; 2] = ["/coderunner-", "/assets/"];
const KEEP: &str = "public, max-age=31536000, immutable";
/// Ask every time whether the file has changed. Otherwise browsers would go on using an
/// old page after an update.
const ASK: &str = "no-cache";

#[derive(Clone)]
pub struct Client {
    files: ServeDir,
    page: ServeFile,
}

impl Client {
    pub fn new(folder: &Path) -> Self {
        if !folder.join(PAGE).is_file() {
            tracing::warn!(
                "there is no client in {}, see README.md; only the API will work",
                folder.display()
            );
        }
        Self {
            // The build has compressed them. Browsers accept Brotli only over HTTPS.
            files: ServeDir::new(folder)
                .precompressed_br()
                .precompressed_gzip(),
            page: ServeFile::new(folder.join(PAGE))
                .precompressed_br()
                .precompressed_gzip(),
        }
    }

    pub async fn serve(mut self, request: Request) -> Response {
        let path = request.uri().path().to_owned();
        if path.starts_with("/api/") {
            return StatusCode::NOT_FOUND.into_response();
        }
        // The client itself decides what to show at addresses such as /editor.
        let is_file = path.rsplit('/').next().is_some_and(|n| n.contains('.'));
        let response = if is_file {
            self.files.try_call(request).await
        } else {
            self.page.try_call(request).await
        };
        let mut response = match response {
            Ok(response) => response.map(Body::new),
            Err(error) => return explain(&error, is_file, &path),
        };
        if response.status() != StatusCode::NOT_FOUND {
            let is_hashed = HASHED.iter().any(|start| path.starts_with(start));
            let cache = if is_hashed { KEEP } else { ASK };
            let cache = HeaderValue::from_static(cache);
            response.headers_mut().insert(header::CACHE_CONTROL, cache);
        }
        response
    }
}

fn explain(error: &io::Error, is_file: bool, path: &str) -> Response {
    use io::ErrorKind::{IsADirectory, NotADirectory, NotFound};
    match error.kind() {
        NotFound | NotADirectory | IsADirectory if is_file => StatusCode::NOT_FOUND.into_response(),
        NotFound => {
            let message = "The client has not been built, see README.md.\n";
            (StatusCode::NOT_FOUND, message).into_response()
        }
        _ => {
            tracing::error!("could not read {path}: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
