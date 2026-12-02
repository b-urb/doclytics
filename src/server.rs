use axum::{
    body::Bytes,
    extract::{Form, State},
    http::{header::{AUTHORIZATION, HOST, ORIGIN, WWW_AUTHENTICATE}, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use crate::llm_api::{ensure_model_available, LlmClient};
use crate::web::{config_page, Notice};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiAuth {
    Basic,
    Forward,
    None,
}

impl UiAuth {
    pub fn from_var(value: Option<String>) -> Result<Self, String> {
        match value.map(|v| v.trim().to_lowercase()).as_deref() {
            None | Some("" | "basic") => Ok(UiAuth::Basic),
            Some("forward") => Ok(UiAuth::Forward),
            Some("none") => Ok(UiAuth::None),
            Some(v) => Err(format!("DOCLYTICS_UI_AUTH must be basic, forward or none, got {:?}", v)),
        }
    }
}

const FORWARD_AUTH_HEADER: &str = "x-authentik-username";

#[derive(Clone)]
struct AppState {
    token: String,
    ui_auth: UiAuth,
    queue: UnboundedSender<u32>,
    llm: Arc<LlmClient>,
}

pub fn router(token: String, ui_auth: UiAuth, queue: UnboundedSender<u32>, llm: Arc<LlmClient>) -> Router {
    Router::new()
        .route("/", get(status_page))
        .route("/config", get(show_config).post(save_config))
        .route("/webhook/document", post(document_webhook))
        .with_state(AppState { token, ui_auth, queue, llm })
}

async fn show_config(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = check_ui(&headers, &state.token, state.ui_auth) {
        return response;
    }
    Html(config_page(&Notice::None)).into_response()
}

async fn save_config(State(state): State<AppState>, headers: HeaderMap, Form(form): Form<HashMap<String, String>>) -> Response {
    if let Err(response) = check_ui(&headers, &state.token, state.ui_auth) {
        return response;
    }
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-site request refused").into_response();
    }
    let edits: Vec<(&str, String)> = crate::config::EDITABLE
        .iter()
        .filter(|key| !crate::config::set_by_env(key))
        .filter_map(|key| form.get(*key).map(|v| (*key, if *key == "BASE_PROMPT" { v.replace("\r\n", "\n") } else { v.trim().to_string() })))
        .filter(|(key, value)| *value != crate::web::current(key))
        .collect();
    let result = async {
        if let Some((_, model)) = edits.iter().find(|(key, value)| *key == "LLM_MODEL" && !value.trim().is_empty()) {
            ensure_model_available(&state.llm, model).await?;
        }
        crate::config::save(&edits)
    }
    .await;
    match result {
        Ok(()) => {
            slog_scope::info!("Config saved from web UI: {:?}", edits.iter().map(|(k, _)| k).collect::<Vec<_>>());
            Html(config_page(&Notice::Saved)).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Html(config_page(&Notice::Error(e)))).into_response(),
    }
}

fn same_origin(headers: &HeaderMap) -> bool {
    let header = |name| headers.get(name).and_then(|v: &axum::http::HeaderValue| v.to_str().ok());
    if let Some(site) = header("sec-fetch-site") {
        return matches!(site, "same-origin" | "none");
    }
    match (header(ORIGIN.as_str()), header(HOST.as_str())) {
        (Some(origin), Some(host)) => origin.split_once("://").map(|(_, h)| h) == Some(host),
        (Some(_), None) => false,
        (None, _) => true,
    }
}

async fn status_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match check_ui(&headers, &state.token, state.ui_auth) {
        Ok(()) => Html(crate::web::status_page(&crate::status::snapshot())).into_response(),
        Err(response) => response,
    }
}

fn check_ui(headers: &HeaderMap, token: &str, auth: UiAuth) -> Result<(), Response> {
    match auth {
        UiAuth::None => Ok(()),
        UiAuth::Forward => match headers.get(FORWARD_AUTH_HEADER).and_then(|v| v.to_str().ok()) {
            Some(user) if !user.trim().is_empty() => Ok(()),
            _ => Err((StatusCode::UNAUTHORIZED, "missing forward auth header").into_response()),
        },
        UiAuth::Basic => {
            let password = headers
                .get(AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Basic "))
                .and_then(|v| STANDARD.decode(v.trim()).ok())
                .and_then(|v| String::from_utf8(v).ok())
                .and_then(|v| v.split_once(':').map(|(_, p)| p.to_string()))
                .unwrap_or_default();
            if constant_time_eq(password.as_bytes(), token.as_bytes()) {
                Ok(())
            } else {
                Err((StatusCode::UNAUTHORIZED, [(WWW_AUTHENTICATE, "Basic realm=\"doclytics\"")]).into_response())
            }
        }
    }
}

async fn document_webhook(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> StatusCode {
    match check_request(&headers, &body, &state.token) {
        Ok(id) => {
            slog_scope::info!("Webhook queued document {}", id);
            match state.queue.send(id) {
                Ok(()) => StatusCode::ACCEPTED,
                Err(_) => StatusCode::SERVICE_UNAVAILABLE,
            }
        }
        Err(status) => {
            slog_scope::warn!("Webhook rejected: {}", status);
            status
        }
    }
}

fn check_request(headers: &HeaderMap, body: &[u8], token: &str) -> Result<u32, StatusCode> {
    let sent = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !constant_time_eq(sent.as_bytes(), token.as_bytes()) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let json: Value = serde_json::from_slice(body).map_err(|_| StatusCode::BAD_REQUEST)?;
    match &json["document_id"] {
        Value::Number(n) => n.as_u64().and_then(|n| u32::try_from(n).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .ok_or(StatusCode::BAD_REQUEST)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, value.parse().unwrap());
        headers
    }

    #[test]
    fn rejects_missing_or_wrong_token() {
        let body = br#"{"document_id": 7}"#;
        assert_eq!(check_request(&HeaderMap::new(), body, "s3cret"), Err(StatusCode::UNAUTHORIZED));
        assert_eq!(check_request(&auth("Bearer wrong"), body, "s3cret"), Err(StatusCode::UNAUTHORIZED));
        assert_eq!(check_request(&auth("s3cret"), body, "s3cret"), Err(StatusCode::UNAUTHORIZED));
    }

    #[test]
    fn refuses_cross_site_posts() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.insert(*k, v.parse().unwrap());
            }
            h
        };
        assert!(same_origin(&headers(&[("sec-fetch-site", "same-origin")])));
        assert!(!same_origin(&headers(&[("sec-fetch-site", "cross-site")])));
        assert!(!same_origin(&headers(&[("sec-fetch-site", "same-site")])));
        assert!(same_origin(&headers(&[("origin", "http://doc:3000"), ("host", "doc:3000")])));
        assert!(!same_origin(&headers(&[("origin", "https://evil.example"), ("host", "doc:3000")])));
        assert!(same_origin(&HeaderMap::new()));
    }

    #[test]
    fn ui_auth_modes() {
        let basic = |user_pass: &str| auth(&format!("Basic {}", STANDARD.encode(user_pass)));
        assert!(check_ui(&basic("anyone:s3cret"), "s3cret", UiAuth::Basic).is_ok());
        assert!(check_ui(&basic("anyone:wrong"), "s3cret", UiAuth::Basic).is_err());
        assert!(check_ui(&auth("Bearer s3cret"), "s3cret", UiAuth::Basic).is_err());
        assert!(check_ui(&HeaderMap::new(), "s3cret", UiAuth::Basic).is_err());
        let mut forwarded = HeaderMap::new();
        forwarded.insert(FORWARD_AUTH_HEADER, "bu".parse().unwrap());
        assert!(check_ui(&forwarded, "s3cret", UiAuth::Forward).is_ok());
        assert!(check_ui(&basic("anyone:s3cret"), "s3cret", UiAuth::Forward).is_err());
        assert!(check_ui(&HeaderMap::new(), "s3cret", UiAuth::None).is_ok());
        assert_eq!(UiAuth::from_var(None), Ok(UiAuth::Basic));
        assert_eq!(UiAuth::from_var(Some(" Forward ".into())), Ok(UiAuth::Forward));
        assert!(UiAuth::from_var(Some("off".into())).is_err());
    }

    #[test]
    fn parses_document_id() {
        let ok = auth("Bearer s3cret");
        assert_eq!(check_request(&ok, br#"{"document_id": 7}"#, "s3cret"), Ok(7));
        assert_eq!(check_request(&ok, br#"{"document_id": "42"}"#, "s3cret"), Ok(42));
        assert_eq!(check_request(&ok, br#"{"document_id": "abc"}"#, "s3cret"), Err(StatusCode::BAD_REQUEST));
        assert_eq!(check_request(&ok, br#"{"document_id": -1}"#, "s3cret"), Err(StatusCode::BAD_REQUEST));
        assert_eq!(check_request(&ok, br#"{}"#, "s3cret"), Err(StatusCode::BAD_REQUEST));
        assert_eq!(check_request(&ok, b"not json", "s3cret"), Err(StatusCode::BAD_REQUEST));
    }
}
