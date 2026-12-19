mod llm_api;
mod paperless;
mod logger;
mod extract;
mod eval;
mod error;
mod server;
mod config;
mod blank_pages;
mod split;
mod status;
mod web;

use reqwest::{Client};
use std::result::Result;

//function that fetches data from the endpoint
//write function that queries a rest endpoint for a given url
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use serde::{Deserialize, Serialize};
use serde_json::{Value};
use crate::extract::{extract, Modes};
use crate::llm_api::{ensure_model_available, LlmClient, LlmConfig};
use crate::paperless::{get_all, get_document, get_document_ids, write_answer, Library};

#[derive(Serialize, Deserialize, Debug, Clone)]
struct Document {
    id: u32,
    correspondent: Option<u32>,
    document_type: Option<u32>,
    storage_path: Option<u32>,
    title: String,
    content: String,
    created: String,
    created_date: Option<String>,
    modified: String,
    added: String,
    archive_serial_number: Option<u32>,
    original_file_name: Option<String>,
    archived_file_name: Option<String>,
    owner: Option<u32>,
    notes: Vec<Value>,
    tags: Vec<u32>,
    user_can_change: bool,
    #[serde(default)]
    page_count: Option<usize>,
    custom_fields: Vec<CustomField>, // Change this to match the structure of the custom_fields array
}

#[derive(Serialize, Deserialize, Debug)]
struct Response<T> {
    count: u32,
    next: Option<String>,
    previous: Option<String>,
    results: Vec<T>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct CustomField {
    value: Option<Value>,
    field: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct Field {
    id: u32,
    name: String,
    data_type: String,
    #[serde(default)]
    extra_data: Value,
}

impl Field {
    /// A select field's labels with the value paperless stores: the option's id, its position before paperless 2.15.
    fn options(&self) -> Vec<(String, Value)> {
        self.extra_data["select_options"].as_array().into_iter().flatten().enumerate().filter_map(|(i, o)| match o {
            Value::String(label) => Some((label.clone(), Value::from(i))),
            _ => Some((o["label"].as_str()?.to_string(), o.get("id")?.clone())),
        }).collect()
    }
}

// Initialize the HTTP client with Paperless API token and base URL
fn init_paperless_client(token: &str) -> Client {
    let mut headers = HeaderMap::new();
    let header_value = HeaderValue::from_str(&format!("Token {}", token))
        .expect("Invalid header value for TOKEN");
    headers.insert(AUTHORIZATION, header_value);

    Client::builder()
        .default_headers(headers)
        .build()
        .expect("Failed to build client")
}

const NO_TAGGED_FIELD: &str = "paperless has no custom field `tagged` (type boolean); create it, doclytics marks processed documents with it";

fn tagged_field(fields: &[Field]) -> Result<u32, String> {
    fields.iter().find(|f| f.name == "tagged").map(|f| f.id).ok_or_else(|| NO_TAGGED_FIELD.to_string())
}

/// Reads paperless's lists and creates the built-in custom fields if asked to.
async fn prepare_library(client: &Client, base_url: &str, fields: Vec<Field>, modes: &Modes) -> Result<Library, Box<dyn std::error::Error>> {
    let mut library = Library::load(client, base_url, fields, modes).await?;
    let missing = modes.missing_fields(&library);
    library.create_fields(client, base_url, missing).await;
    Ok(library)
}

async fn process_document_by_id(client: &Client, llm: &LlmClient, model: &str, base_url: &str, id: u32) -> Result<(), Box<dyn std::error::Error>> {
    let modes = Modes::from_vars(config::var)?;
    let mut library = prepare_library(client, base_url, get_all(client, base_url, "custom_fields").await?, &modes).await?;
    let _ = process_document(client, llm, model, base_url, &modes, &mut library, id).await;
    Ok(())
}

/// Processes one document and logs and counts the outcome; the error is only for the caller to spot an outage.
async fn process_document(client: &Client, llm: &LlmClient, model: &str, base_url: &str, modes: &Modes, library: &mut Library, id: u32) -> Result<(), Box<dyn std::error::Error>> {
    let errors_before = status::errors_total();
    match try_document(client, llm, model, base_url, modes, library, id).await {
        Ok(false) => Ok(()),
        Ok(true) => {
            status::document_done(errors_before);
            Ok(())
        }
        Err(e) => {
            slog_scope::error!("Error while processing document {}: {}", id, e);
            status::document_done(errors_before);
            Err(e)
        }
    }
}

/// Whether there was something to do. Reads the document fresh, so changes made since the run listed it are kept.
async fn try_document(client: &Client, llm: &LlmClient, model: &str, base_url: &str, modes: &Modes, library: &mut Library, id: u32) -> Result<bool, Box<dyn std::error::Error>> {
    let model = &LlmConfig::from_vars(config::var).map(|c| c.model).unwrap_or_else(|_| model.to_string());
    let blank_config = blank_pages::Config::from_vars(config::var)?;
    let split_config = split::Config::from_vars(config::var)?;
    let tagged = tagged_field(&library.fields)?;
    let mut attempt = 1;
    let document = loop {
        match get_document(client, base_url, id).await {
            Ok(document) => break document,
            Err(e) if attempt < 5 => slog_scope::warn!("Document {} not readable yet (attempt {}): {}", id, attempt, e),
            Err(e) => return Err(e as Box<dyn std::error::Error>),
        }
        attempt += 1;
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    };
    if is_tagged(&document, &library.fields) {
        slog_scope::info!("Document {} is already tagged, skipping", id);
        return Ok(false);
    }
    let document = match split::split_if_multiple(client, base_url, llm, model, tagged, &document, split_config).await {
        split::Outcome::Handled => return Ok(false),
        split::Outcome::Unchanged => document,
        split::Outcome::Reread(fresh) => fresh,
    };
    slog_scope::trace!("Document Content: {}", document.content);
    let result = match extract(llm, model, modes, library, &document).await {
        Ok(answer) => write_answer(client, base_url, library, tagged, &document, answer).await,
        Err(e) => {
            slog_scope::error!("Document {}: no metadata, left untagged: {}", id, e);
            Ok(())
        }
    };
    blank_pages::remove_blank_pages(client, base_url, &document, blank_config).await;
    result.map(|_| true)
}

/// Paperless unreachable or failing, not a problem with one document.
fn is_outage(e: &(dyn std::error::Error + 'static)) -> bool {
    e.downcast_ref::<reqwest::Error>().is_some_and(|e| e.is_connect() || e.is_timeout() || e.status().is_some_and(|s| s.is_server_error()))
}

fn is_tagged(document: &Document, fields: &[Field]) -> bool {
    fields.iter().filter(|f| f.name == "tagged").any(|f| {
        document.custom_fields.iter().any(|cf| cf.field == f.id && cf.value == Some(Value::Bool(true)))
    })
}

/// Fails when the document list cannot be read in full (nothing is processed then) or paperless goes down during the run, so a scheduled Job shows the run as failed.
async fn process_documents(client: &Client, llm: &LlmClient, model: &str, base_url: &str, filter: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    let fields: Vec<Field> = get_all(client, base_url, "custom_fields").await?;
    tagged_field(&fields)?;
    let ids = get_document_ids(client, base_url, filter, true).await
        .map_err(|e| format!("Error while interacting with paperless, no document processed: {}", e))?;
    if ids.is_empty() {
        status::run_finished();
        return Ok(());
    }
    let modes = Modes::from_vars(config::var)?;
    let mut library = prepare_library(client, base_url, fields, &modes).await?;
    let mut failures_in_a_row = 0;
    for id in ids {
        match process_document(client, llm, model, base_url, &modes, &mut library, id).await {
            Ok(()) => failures_in_a_row = 0,
            Err(e) if !is_outage(e.as_ref()) => {}
            Err(_) => {
                failures_in_a_row += 1;
                if failures_in_a_row >= 3 {
                    return Err(format!("{} documents in a row failed, paperless may be down; run stopped, the rest waits for the next one", failures_in_a_row).into());
                }
            }
        }
    }
    status::run_finished();
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Err(e) = config::load() {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }
    logger::init(); // Initializes the global logger
    slog_scope::info!("Application started, version: {}", env!("CARGO_PKG_VERSION"));
    let token = config::var("PAPERLESS_TOKEN").expect("PAPERLESS_TOKEN is not set");
    let base_url = config::var("PAPERLESS_BASE_URL").expect("PAPERLESS_BASE_URL is not set");
    let client = init_paperless_client(&token);

    let llm_config = LlmConfig::from_vars(config::var).unwrap_or_else(|e| panic!("{}", e));
    slog_scope::info!("Using LLM {} at {} (zero data retention: {})", llm_config.model, llm_config.base_url, llm_config.zdr);
    if llm_config.zdr && !llm_config.base_url.contains("openrouter.ai") {
        slog_scope::warn!("DOCLYTICS_ZDR is only enforced by OpenRouter; {} ignores or rejects it", llm_config.base_url);
    }
    let llm = std::sync::Arc::new(LlmClient::new(&llm_config));
    let model = llm_config.model.clone();
    if let Err(e) = ensure_model_available(&llm, &model).await {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }

    if let Err(e) = Modes::from_vars(config::var).map(|_| ()).and(blank_pages::Config::from_vars(config::var).map(|_| ())).and(split::Config::from_vars(config::var).map(|_| ())) {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(command) = args.first() {
        if command != "eval" {
            eprintln!("Error: unknown command {:?}; run doclytics without arguments, or doclytics eval", command);
            std::process::exit(1);
        }
        return eval::run(&args[1..], &client, &llm, &model, &base_url).await;
    }

    let filter = config::var("PAPERLESS_FILTER").filter(|f| !f.trim().is_empty());
    if filter.as_deref().is_some_and(|f| f.contains('%') || f.contains('&')) {
        slog_scope::warn!("PAPERLESS_FILTER contains % or &: since 2.7.5 doclytics URL-encodes it, so give it as plain text, not encoded and without extra URL parameters");
    }

    let Some(token) = config::var("DOCLYTICS_WEBHOOK_TOKEN").filter(|t| !t.is_empty()) else {
        return process_documents(&client, &llm, &model, &base_url, filter.as_deref()).await;
    };
    let port: u16 = config::var("DOCLYTICS_PORT").unwrap_or_else(|| "3000".to_string()).parse()?;
    let ui_auth = server::UiAuth::from_var(config::var("DOCLYTICS_UI_AUTH")).unwrap_or_else(|e| {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    });
    let (queue, mut queued) = tokio::sync::mpsc::unbounded_channel();
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    slog_scope::info!("Webhook server and web UI listening on port {} (UI auth: {:?})", port, ui_auth);
    let app = server::router(token, ui_auth, queue, llm.clone());
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            slog_scope::error!("Webhook server stopped: {}", e);
            std::process::exit(1);
        }
    });

    if let Err(e) = process_documents(&client, &llm, &model, &base_url, filter.as_deref()).await {
        slog_scope::error!("Error while processing pending documents: {}", e);
    }
    while let Some(id) = queued.recv().await {
        let model = LlmConfig::from_vars(config::var).map(|c| c.model).unwrap_or_else(|_| model.clone());
        if let Err(e) = process_document_by_id(&client, &llm, &model, &base_url, id).await {
            slog_scope::error!("Error while processing document {}: {}", id, e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Page 1 of the document list answers, page 2 fails: the run must fail and change nothing.
    #[tokio::test]
    async fn failed_list_page_fails_the_run_and_changes_nothing() {
        use axum::http::{Method, StatusCode, Uri};
        use std::sync::{Arc, Mutex};
        let requests: Arc<Mutex<Vec<String>>> = Default::default();
        let log = requests.clone();
        let app = axum::Router::new().fallback(move |method: Method, uri: Uri| {
            let log = log.clone();
            async move {
                log.lock().unwrap().push(format!("{} {}", method, uri));
                let query = uri.query().unwrap_or_default().to_string();
                match uri.path() {
                    "/api/custom_fields/" => (StatusCode::OK, r#"{"count":1,"next":null,"previous":null,"results":[{"id":1,"name":"tagged","data_type":"boolean"}]}"#.to_string()),
                    "/api/documents/" if query.contains("page=1") => (StatusCode::OK, r#"{"count":2,"next":"http://x/api/documents/?page=2","previous":null,"results":[{"id":7}]}"#.to_string()),
                    "/api/documents/" => (StatusCode::INTERNAL_SERVER_ERROR, "boom".to_string()),
                    _ => (StatusCode::OK, "{}".to_string()),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let llm = LlmClient::new(&LlmConfig::from_vars(|k| (k == "LLM_BASE_URL").then(|| format!("{}/v1", base_url))).unwrap());

        let result = process_documents(&Client::new(), &llm, "m", &base_url, None).await;

        assert!(result.is_err(), "a failed list page must fail the run");
        let requests = requests.lock().unwrap();
        assert!(requests.iter().all(|r| r.starts_with("GET /api/custom_fields/") || r.starts_with("GET /api/documents/?")), "no document read or changed: {:?}", requests);
        assert_eq!(requests.iter().filter(|r| r.contains("page=2")).count(), 3, "the list is read again before the run fails");
    }

    /// Two documents: one LLM call and one update each, paperless's lists read once, a new tag created once and reused.
    #[tokio::test]
    async fn a_document_costs_one_llm_call_and_one_update() {
        use axum::http::{Method, Uri};
        use serde_json::json;
        use std::sync::{Arc, Mutex};
        let requests: Arc<Mutex<Vec<(String, Value)>>> = Default::default();
        let log = requests.clone();
        let app = axum::Router::new().fallback(move |method: Method, uri: Uri, body: axum::body::Bytes| {
            let log = log.clone();
            async move {
                let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                log.lock().unwrap().push((format!("{} {}", method, uri.path()), body.clone()));
                let list = |results: Value| json!({"count": 1, "next": null, "previous": null, "results": results});
                axum::Json(match (method.as_str(), uri.path()) {
                    ("GET", "/api/custom_fields/") => list(json!([{"id": 1, "name": "tagged", "data_type": "boolean"}, {"id": 2, "name": "due", "data_type": "date"}])),
                    ("GET", "/api/documents/") => list(json!([{"id": 7}, {"id": 8}])),
                    ("GET", "/api/document_types/") => list(json!([{"id": 20, "name": "Invoice"}])),
                    ("GET", "/api/tags/" | "/api/correspondents/") => list(json!([])),
                    ("POST", "/api/tags/") => json!({"id": 30, "name": body["name"]}),
                    ("POST", "/v1/chat/completions") => json!({"choices": [{"message": {"content": json!({"title": "Bill", "custom_fields": {"due": "2026-03-01"}, "tags": ["Power"], "document_type": "Invoice", "correspondent": "ACME"}).to_string()}}]}),
                    ("GET", path) => json!({
                        "id": path.trim_matches('/').rsplit('/').next().unwrap().parse::<u32>().unwrap(), "correspondent": null, "document_type": null, "storage_path": null,
                        "title": "scan", "content": "text", "created": "", "created_date": null, "modified": "", "added": "", "archive_serial_number": null,
                        "original_file_name": null, "archived_file_name": null, "owner": null, "notes": [], "tags": [4], "user_can_change": true, "custom_fields": []
                    }),
                    _ => json!({}),
                })
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let llm = LlmClient::new(&LlmConfig::from_vars(|k| (k == "LLM_BASE_URL").then(|| format!("{}/v1", base_url))).unwrap());
        let client = Client::new();
        let modes = Modes::from_vars(|k| (k == "DOCLYTICS_EXTRACT_TAGS").then(|| "create".to_string())).unwrap();
        let mut library = prepare_library(&client, &base_url, get_all(&client, &base_url, "custom_fields").await.unwrap(), &modes).await.unwrap();

        for id in [7, 8] {
            let document = get_document(&client, &base_url, id).await.unwrap();
            let answer = extract(&llm, "m", &modes, &library, &document).await.unwrap();
            write_answer(&client, &base_url, &mut library, 1, &document, answer).await.unwrap();
        }

        let requests = requests.lock().unwrap();
        let count = |request: &str| requests.iter().filter(|(r, _)| r == request).count();
        assert_eq!(count("POST /v1/chat/completions"), 2);
        assert_eq!(count("POST /api/tags/"), 1);
        for list in ["custom_fields", "tags", "document_types", "correspondents"] {
            assert_eq!(count(&format!("GET /api/{}/", list)), 1, "{}", list);
        }
        for id in [7, 8] {
            let updates: Vec<&Value> = requests.iter().filter(|(r, _)| *r == format!("PATCH /api/documents/{}/", id)).map(|(_, b)| b).collect();
            assert_eq!(updates, vec![&json!({"title": "Bill", "tags": [4, 30], "document_type": 20, "custom_fields": [{"field": 1, "value": true}, {"field": 2, "value": "2026-03-01"}]})]);
        }
    }

    #[test]
    fn test_is_tagged() {
        let fields = vec![Field { id: 3, name: "tagged".into(), data_type: "boolean".into(), extra_data: Value::Null }];
        let mut doc: Document = serde_json::from_value(serde_json::json!({
            "id": 1, "correspondent": null, "document_type": null, "storage_path": null, "title": "t",
            "content": "", "created": "", "created_date": null, "modified": "", "added": "",
            "archive_serial_number": null, "original_file_name": null, "archived_file_name": null,
            "owner": null, "notes": [], "tags": [], "user_can_change": true,
            "custom_fields": [{"field": 3, "value": false}]
        })).unwrap();
        assert!(!is_tagged(&doc, &fields));
        doc.custom_fields[0].value = Some(Value::Bool(true));
        assert!(is_tagged(&doc, &fields));
    }
}
