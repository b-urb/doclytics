mod llm_api;
mod paperless;
mod logger;
mod paperless_defaultfields;
mod util;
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
use crate::llm_api::{ensure_model_available, generate_response, LlmClient, LlmConfig};
use crate::paperless::{get_document, get_document_ids, get_default_fields, query_custom_fields, update_document_fields, PaperlessDefaultFieldType};
use substring::Substring;
use crate::paperless_defaultfields::extract_default_fields;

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
}

#[derive(Clone, Copy)]
enum Mode {
    NoAnalyze,
    Create,
    NoCreate,
}
impl Mode {
    fn from_int(value: i32) -> Self {
        match value {
            2 => Mode::Create,
            1 => Mode::NoCreate,
            0 => Mode::NoAnalyze,
            _ => Mode::NoCreate,
        }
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

// Refactor the main process into a function for better readability
fn prompt_and_mode() -> (String, Mode) {
    let language = config::var("LANGUAGE").unwrap_or_else(|| "EN".to_string()).to_uppercase();
    let base_prompt;

    match language.as_ref() {
        "DE" => base_prompt = "Bitte ziehe die Metadaten aus dem bereitgestelltem Dokument \
        und antworte im JSON format. \
        Die Felder, welche ich brauche sind:\
         title,topic,sender,recipient,urgency(mit werten entweder n/a oder low oder medium oder high),\
         date_received(im maschinenlesbarem format),category.\
         Analysiere das Dokument, um die Werte für diese Felder zu finden und forme die Antwort als JSON-Objekt. \
         Verwende die wahrscheinlichste Antwort für jedes Feld in der gleichen Sprache wie das Dokument. \
         Die Antwort sollte nur JSON-Daten enthalten, bei denen die Schlüssel und Werte alle in einfacher Textform \
         (keine verschachtelten Objekte) vorliegen, um von einem anderen Programm direkt analysiert werden zu können. \
         Also keine zusätzlichen Texte oder Erklärungen, der Antworttext sollte mit geschweiften Klammern beginnen und enden, \
         die das JSON-Objekt umfassen ".to_string(),
        _ => base_prompt = "Please extract metadata\
        from the provided document and return it in JSON format.\
        The fields I need are:\
         title,topic,sender,recipient,urgency(with value either n/a or low or medium or high),\
         date_received(in machine-readable format),category.\
          Analyze the document to find the values for these fields and format the response as a \
          JSON object. Use the most likely answer for each field. \
          The response should contain only JSON data where the key and values are all in simple string \
          format(no nested object) for direct parsing by another program. So no additional text or \
          explanation, no introtext, the answer should start and end with curly brackets \
          delimiting the json object ".to_string()
    };

    let prompt_base = config::var("BASE_PROMPT").unwrap_or_else(|| base_prompt.to_string());

    let mode_env = config::var("MODE").unwrap_or_else(|| "0".to_string());
    let mode_int = mode_env.parse::<i32>().unwrap_or(0);
    (prompt_base, Mode::from_int(mode_int))
}

async fn process_document_by_id(client: &Client, llm: &LlmClient, model: &str, base_url: &str, id: u32) -> Result<(), Box<dyn std::error::Error>> {
    let fields = query_custom_fields(client, base_url).await?;
    process_document(client, llm, model, base_url, &fields, id).await
}

/// Reads the document fresh, so changes made since the run listed it are kept.
async fn process_document(client: &Client, llm: &LlmClient, model: &str, base_url: &str, fields: &Vec<Field>, id: u32) -> Result<(), Box<dyn std::error::Error>> {
    let (prompt_base, mode) = prompt_and_mode();
    let model = &LlmConfig::from_vars(config::var).map(|c| c.model).unwrap_or_else(|_| model.to_string());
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
    if is_tagged(&document, fields) {
        slog_scope::info!("Document {} is already tagged, skipping", id);
        return Ok(());
    }
    process_documents_batch(&vec![document], llm, model, &prompt_base, client, fields, base_url, mode).await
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
    let fields = query_custom_fields(client, base_url).await?;
    let has_tagged_field = fields.iter().any(|f| f.name == "tagged");
    let ids = get_document_ids(client, base_url, filter, has_tagged_field).await
        .map_err(|e| format!("Error while interacting with paperless, no document processed: {}", e))?;
    let mut failures_in_a_row = 0;
    for id in ids {
        match process_document(client, llm, model, base_url, &fields, id).await {
            Ok(()) => failures_in_a_row = 0,
            Err(e) if !is_outage(e.as_ref()) => slog_scope::error!("Error while processing document {}: {}", id, e),
            Err(e) => {
                slog_scope::error!("Error while processing document {}: {}", id, e);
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

async fn process_documents_batch(documents: &Vec<Document>, llm: &LlmClient, model: &str, prompt_base: &String, client: &Client, fields: &Vec<Field>, base_url: &str, mode: Mode) -> Result<(), Box<dyn std::error::Error>> {
    let tag_mode = create_mode_from_env("DOCLYTICS_TAGS");
    let doctype_mode = create_mode_from_env("DOCLYTICS_DOCTYPE");
    let correspondent_mode = create_mode_from_env("DOCLYTICS_CORRESPONDENT");
    let blank_config = blank_pages::Config::from_vars(config::var)?;
    let split_config = split::Config::from_vars(config::var)?;

    Ok(for document in documents {
        if is_tagged(document, fields) {
            slog_scope::debug!("Document {} is already tagged, skipping", document.id);
            continue;
        }
        let reread;
        let document = match split::split_if_multiple(client, base_url, llm, model, fields, document, split_config).await {
            split::Outcome::Handled => continue,
            split::Outcome::Unchanged => document,
            split::Outcome::Reread(fresh) if is_tagged(&fresh, fields) => {
                slog_scope::info!("Document {} was tagged during the split check, skipping", fresh.id);
                continue;
            }
            split::Outcome::Reread(fresh) => {
                reread = fresh;
                &reread
            }
        };
        let errors_before = status::errors_total();
        slog_scope::trace!("Document Content: {}", document.content);
        slog_scope::info!("Generate Response with LLM {}", model);
        slog_scope::debug!("with Prompt: {}", prompt_base);

        generate_response_and_extract_data(llm, &model, &prompt_base, client, &fields, base_url, mode, &document).await;
        for (field_mode, field_type) in [
            (tag_mode, PaperlessDefaultFieldType::Tag),
            (doctype_mode, PaperlessDefaultFieldType::DocumentType),
            (correspondent_mode, PaperlessDefaultFieldType::Correspondent),
        ] {
            if matches!(field_mode, Mode::NoAnalyze) {
                continue;
            }
            match get_default_fields(client, base_url, field_type).await {
                Ok(default_fields) => {
                    if let Some(err) = extract_default_fields(llm, &model, &prompt_base, client, &default_fields, base_url, &document, field_mode, field_type).await {
                        slog_scope::error!("Error while getting {}: {:?}", field_type.to_string(), err);
                    }
                }
                Err(e) => slog_scope::error!("Error while interacting with paperless: {}", e),
            }
        }
        blank_pages::remove_blank_pages(client, base_url, &document, blank_config).await;
        status::document_done(errors_before);
    })
}

async fn generate_response_and_extract_data(llm: &LlmClient, model: &str, prompt_base: &String, client: &Client, fields: &Vec<Field>, base_url: &str, mode: Mode, document: &Document) {
    let prompt = format!("{} {}", prompt_base, document.content);

    match generate_response(llm, &model.to_string(), prompt).await {
        Ok(res) => {
            // Log the response from the generate_response call
            slog_scope::debug!("LLM Response: {}", res);

            match extract_json_object(&res) {
                Ok(json_str) => {
                    // Log successful JSON extraction
                    slog_scope::debug!("Extracted JSON Object: {}", json_str);

                    match serde_json::from_str(&json_str) {
                        Ok(json) => update_document_fields(client, document, &fields, &json, base_url, mode).await.unwrap_or_default(), //TODO: Fix unwrap
                        Err(e) => {
                            slog_scope::error!("Error parsing llm response json {}", e.to_string());
                            slog_scope::debug!("JSON String was: {}", &json_str);
                        }
                    }
                }
                Err(e) => slog_scope::error!("{}", e),
            }
        }
        Err(e) => {
            slog_scope::error!("Error generating llm response: {}", e);
        }
    }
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

    if let Err(e) = blank_pages::Config::from_vars(config::var).and(split::Config::from_vars(config::var)) {
        eprintln!("Error: {}", e);
        std::process::exit(1);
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

fn extract_json_object(input: &str) -> Result<String, String> {
    let mut brace_count = 0;
    let mut json_start = None;
    let mut json_end = None;
    let mut in_string = false;
    let mut escaped = false;

    for (i, c) in input.chars().enumerate() {
        if in_string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' if brace_count > 0 => in_string = true,
            '{' | '[' => {
                if brace_count == 0 {
                    json_start = Some(i);
                }
                brace_count += 1;
            }
            '}' | ']' if brace_count > 0 => {
                brace_count -= 1;
                if brace_count == 0 {
                    json_end = Some(i);
                    break; // Found the complete JSON object
                }
            }
            _ => {}
        }
    }

    if let (Some(start), Some(end)) = (json_start, json_end) {
        slog_scope::debug!("{}", input.substring(start, end + 1));
        Ok(input.substring(start, end + 1).to_string())
    } else {
        let error_msg = "No JSON object found in the response!".to_string();
        slog_scope::debug!("{}", error_msg);
        Err(error_msg)
    }
}

fn create_mode_from_env(env_key: &str) -> Mode {
    let mode_env = config::var(env_key).unwrap_or_else(|| "1".to_string());
    let mode_int = mode_env.parse::<i32>().unwrap_or(1);
    Mode::from_int(mode_int)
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

    #[test]
    fn test_extract_json_object() {
        let json_str = "Some text before JSON object {\"key\": \"value\"} Some text after";
        assert_eq!(
            extract_json_object(json_str).unwrap(),
            "{\"key\": \"value\"}"
        );

        let json_array_str = "Some text before JSON array [1,2,3] Some text after";
        assert_eq!(
            extract_json_object(json_array_str).unwrap(),
            "[1,2,3]"
        );

        let brackets_in_strings = r#"Say "hi" ] {"a": "4711] \"}", "b": [1]} more"#;
        assert_eq!(extract_json_object(brackets_in_strings).unwrap(), r#"{"a": "4711] \"}", "b": [1]}"#);

        let empty_json_str = "No JSON object or array here";
        assert!(extract_json_object(empty_json_str).is_err());
    }

    #[test]
    fn test_is_tagged() {
        let fields = vec![Field { id: 3, name: "tagged".into(), data_type: "boolean".into() }];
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
