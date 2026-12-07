use axum::Router;

#[cfg(feature = "embedded-web")]
mod inner {
    use axum::{
        body::Body,
        http::{header, StatusCode, Uri},
        response::{IntoResponse, Response},
        routing::get,
        Router,
    };
    use rust_embed::RustEmbed;

    #[derive(RustEmbed)]
    #[folder = "web/dist"]
    struct PatientAssets;

    #[derive(RustEmbed)]
    #[folder = "web/dist-staff"]
    struct StaffAssets;

    fn serve_embedded<A: RustEmbed>(uri: Uri, fallback_html: &str) -> Response {
        let raw = uri.path().trim_start_matches('/');
        if raw.split('/').any(|seg| seg == "..") {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let candidate = if raw.is_empty() { fallback_html } else { raw };

        let (served_path, asset) = match A::get(candidate) {
            Some(file) => (candidate, file),
            None => match A::get(fallback_html) {
                Some(file) => (fallback_html, file),
                None => match A::get("index.html") {
                    Some(file) => ("index.html", file),
                    None => return StatusCode::NOT_FOUND.into_response(),
                },
            },
        };

        let mime = mime_guess::from_path(served_path).first_or_octet_stream();
        let cache = if served_path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-store"
        };

        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime.as_ref())
            .header(header::CACHE_CONTROL, cache)
            .body(Body::from(asset.data.into_owned()))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }

    pub fn attach_patient(api: Router) -> Router {
        api.fallback(get(|uri: Uri| async move {
            serve_embedded::<PatientAssets>(uri, "index.html")
        }))
    }

    pub fn attach_staff(api: Router) -> Router {
        api.fallback(get(|uri: Uri| async move {
            serve_embedded::<StaffAssets>(uri, "staff.html")
        }))
    }

    pub fn is_available() -> bool {
        true
    }
}

#[cfg(not(feature = "embedded-web"))]
mod inner {
    use axum::Router;

    pub fn attach_patient(api: Router) -> Router {
        api
    }

    pub fn attach_staff(api: Router) -> Router {
        api
    }

    pub fn is_available() -> bool {
        false
    }
}

pub fn attach_embedded_patient_assets(api: Router) -> Router {
    inner::attach_patient(api)
}

pub fn attach_embedded_staff_assets(api: Router) -> Router {
    inner::attach_staff(api)
}

pub fn embedded_assets_compiled() -> bool {
    inner::is_available()
}
