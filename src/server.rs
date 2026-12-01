use axum::{
    body::Bytes,
    extract::State,
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    routing::post,
    Router,
};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone)]
struct AppState {
    token: String,
    queue: UnboundedSender<u32>,
}

pub fn router(token: String, queue: UnboundedSender<u32>) -> Router {
    Router::new()
        .route("/webhook/document", post(document_webhook))
        .with_state(AppState { token, queue })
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
