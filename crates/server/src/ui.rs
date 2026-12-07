//! The UI files. The binary embeds them and gives them to the server.

use std::borrow::Cow;

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use http::{HeaderValue, StatusCode, Uri, header};

use crate::state::AppState;

/// One embedded file.
#[derive(Debug, Clone)]
pub struct UiFile {
    pub bytes: Cow<'static, [u8]>,
    /// The media type.
    pub media: String,
}

/// The embedded UI build.
pub trait UiFiles: Send + Sync + 'static {
    /// The file at a path without the first `/`, for example
    /// `assets/app.js`.
    fn get(&self, path: &str) -> Option<UiFile>;
}

/// A build without UI files.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoUi;

impl UiFiles for NoUi {
    fn get(&self, _: &str) -> Option<UiFile> {
        None
    }
}

/// The `Content-Security-Policy` of the UI. See
/// `design/operations#security-hardening`.
pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
img-src 'self' data:; connect-src 'self'; font-src 'self'; frame-ancestors 'none'; \
base-uri 'none'; form-action 'self'";

/// Sets the security headers of a UI answer: the CSP (no frames, so no
/// clickjacking), `nosniff` and the referrer policy.
fn harden(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    response
}

const NO_UI: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>Bembel</title></head><body><p>This build holds no UI files. \
The API is at <code>/v1</code>.</p></body></html>";

/// Serves a UI file. A path that is no file gives `index.html`: the UI
/// routes in the browser. Each answer has the security headers.
pub async fn serve(State(state): State<AppState>, uri: Uri) -> Response {
    harden(file_response(&state, &uri))
}

fn file_response(state: &AppState, uri: &Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let is_asset = path.starts_with("assets/");
    let file = state.ui.get(path).filter(|_| !path.is_empty()).or_else(|| {
        if is_asset {
            None
        } else {
            state.ui.get("index.html")
        }
    });
    let (file, cache) = match file {
        Some(file) if is_asset => (file, "public, max-age=31536000, immutable"),
        Some(file) => (file, "no-cache"),
        None if is_asset => return StatusCode::NOT_FOUND.into_response(),
        None => (
            UiFile {
                bytes: Cow::Borrowed(NO_UI.as_bytes()),
                media: "text/html; charset=utf-8".into(),
            },
            "no-cache",
        ),
    };
    let mut response = file.bytes.into_owned().into_response();
    let headers = response.headers_mut();
    if let Ok(media) = HeaderValue::from_str(&file.media) {
        headers.insert(header::CONTENT_TYPE, media);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response
}
