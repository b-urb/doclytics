use std::collections::HashMap;
use std::fmt;
use std::fmt::Debug;
use reqwest::Client;
use serde::de::{DeserializeOwned, StdError};
use serde_json::{Map, Value};
use crate::{CustomField, Document, Field, Mode, Response};
use serde::{Deserialize, Serialize};
use crate::util::normalize_string;

#[derive(Clone, Copy)]
pub enum PaperlessDefaultFieldType {
    Tag,
    DocumentType,
    Correspondent,
}

impl PaperlessDefaultFieldType {
    pub fn to_string(self) -> &'static str {
        match self {
            PaperlessDefaultFieldType::Tag => "tags",
            PaperlessDefaultFieldType::DocumentType => "document_types",
            PaperlessDefaultFieldType::Correspondent => "correspondents",
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct DefaultField {
    #[serde(skip_serializing_if = "Option::is_none")] // Skip `id` if it's None
    id: Option<u32>,
    slug: String,
    name: String,
    matching_algorithm: u8,
}

/// Paperless's full-text search cannot read custom fields, so untagged documents are asked for with a field query.
pub const UNTAGGED_QUERY: (&str, &str) = ("custom_field_query", r#"["NOT",["tagged","exact",true]]"#);

/// The documents not tagged yet, narrowed by the full-text query `filter` (`PAPERLESS_FILTER`). Before the `tagged` field exists, all of them.
pub fn documents_url(url: &str, filter: Option<&str>, has_tagged_field: bool) -> Result<reqwest::Url, Box<dyn StdError + Send + Sync>> {
    let mut params: Vec<(&str, &str)> = filter.map(|f| ("query", f)).into_iter().collect();
    if has_tagged_field {
        params.push(UNTAGGED_QUERY);
    }
    Ok(reqwest::Url::parse_with_params(&format!("{}/api/documents/", url), params)?)
}

/// Ids of all matching documents, read in full before any is processed: tagging shrinks the default result set, so paging through it while processing would skip documents. Fails if any page fails.
pub async fn get_document_ids(client: &Client, url: &str, filter: Option<&str>, has_tagged_field: bool) -> Result<Vec<u32>, Box<dyn StdError + Send + Sync>> {
    let base = documents_url(url, filter, has_tagged_field)?;
    slog_scope::info!("Retrieve Documents from paperless at: {}", base);
    // A run on part of the list would look complete, so a failed page reads the list again from page 1, and fails the run before a document is touched if it keeps failing.
    let mut attempt = 1;
    let ids = loop {
        match read_document_ids(client, &base).await {
            Ok(ids) => break ids,
            Err(e) if attempt < LIST_ATTEMPTS => slog_scope::warn!("Reading the document list failed (attempt {}), reading it again: {}", attempt, e),
            Err(e) => return Err(e),
        }
        attempt += 1;
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    };
    slog_scope::info!("Successfully retrieved {} Documents", ids.len());
    Ok(ids)
}

const LIST_ATTEMPTS: u32 = 3;

async fn read_document_ids(client: &Client, base: &reqwest::Url) -> Result<Vec<u32>, Box<dyn StdError + Send + Sync>> {
    let mut ids = Vec::new();
    for page in 1.. {
        let mut page_url = base.clone();
        page_url.query_pairs_mut().append_pair("fields", "id").append_pair("ordering", "id").append_pair("page_size", "100").append_pair("page", &page.to_string());
        let read = async {
            let body: Value = client.get(page_url).send().await?.error_for_status()?.json().await?;
            let results = body["results"].as_array().ok_or_else(|| format!("document list without results: {}", body))?;
            let page_ids: Vec<u32> = results.iter().filter_map(|d| d["id"].as_u64()).map(|id| id as u32).collect();
            Ok::<_, Box<dyn StdError + Send + Sync>>((page_ids, body["next"].is_null()))
        };
        let (page_ids, last) = read.await.map_err(|e| format!("reading page {} of the document list failed: {}", page, e))?;
        ids.extend(page_ids);
        if last {
            break;
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub async fn get_document(
    client: &Client,
    base_url: &str,
    id: u32,
) -> Result<Document, Box<dyn StdError + Send + Sync>> {
    slog_scope::info!("Retrieve document {} from paperless", id);
    let response = client.get(format!("{}/api/documents/{}/", base_url, id)).send().await?;
    Ok(response.error_for_status()?.json().await?)
}

/// Up to three attempts, so that one failed read does not cost a document its check.
pub async fn retry<T, F: std::future::Future<Output = Result<T, Box<dyn StdError + Send + Sync>>>>(read: impl Fn() -> F) -> Result<T, Box<dyn StdError + Send + Sync>> {
    for _ in 0..2 {
        match read().await {
            Err(e) if !e.downcast_ref::<reqwest::Error>().and_then(reqwest::Error::status).is_some_and(|s| s.is_client_error()) => {
                slog_scope::warn!("Reading from paperless failed, retrying: {}", e);
            }
            result => return result,
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    read().await
}

/// Changes with the document's file, also before paperless has read the new file's text.
pub async fn original_checksum(client: &Client, base_url: &str, id: u32) -> Result<String, Box<dyn StdError + Send + Sync>> {
    let response = client.get(format!("{}/api/documents/{}/metadata/", base_url, id)).send().await?;
    let metadata: Value = response.error_for_status()?.json().await?;
    Ok(metadata["original_checksum"].as_str().ok_or("no original_checksum in the metadata")?.to_string())
}

pub async fn download_archive(client: &Client, base_url: &str, id: u32) -> Result<Vec<u8>, Box<dyn StdError + Send + Sync>> {
    let response = client.get(format!("{}/api/documents/{}/download/", base_url, id)).send().await?;
    Ok(response.error_for_status()?.bytes().await?.to_vec())
}

/// Whether paperless may have accepted a `bulk_edit` that failed: the answer got lost on the way back.
pub fn may_have_been_accepted(e: &Box<dyn StdError + Send + Sync>) -> bool {
    e.downcast_ref::<reqwest::Error>().is_some_and(|e| !e.is_connect() && !e.is_builder())
}

/// Returns paperless's answer: `task_id` when it queued the work (paperless 3), Null when the answer could not be read.
async fn bulk_edit(client: &Client, base_url: &str, id: u32, method: &str, parameters: Value) -> Result<Value, Box<dyn StdError + Send + Sync>> {
    let body = serde_json::json!({"documents": [id], "method": method, "parameters": parameters});
    let response = client.post(format!("{}/api/documents/bulk_edit/", base_url)).json(&body).send().await?;
    if let Err(e) = response.error_for_status_ref() {
        if matches!(response.status().as_u16(), 502 | 504 | 520..=524) {
            return Err(e.into());
        }
        return Err(format!("{}: {}", e, response.text().await.unwrap_or_default()).into());
    }
    Ok(response.json().await.unwrap_or_default())
}

pub async fn delete_pages(client: &Client, base_url: &str, id: u32, pages: &[u32]) -> Result<(), Box<dyn StdError + Send + Sync>> {
    bulk_edit(client, base_url, id, "delete_pages", serde_json::json!({"pages": pages})).await.map(|_| ())
}

pub async fn split_document(client: &Client, base_url: &str, id: u32, pages: &str, delete_originals: bool) -> Result<Value, Box<dyn StdError + Send + Sync>> {
    bulk_edit(client, base_url, id, "split", serde_json::json!({"pages": pages, "delete_originals": delete_originals})).await
}

/// Splits a document into page groups in any order, which `split` cannot. The token's user must own the document.
pub async fn edit_pdf(client: &Client, base_url: &str, id: u32, groups: &[Vec<u32>], delete_original: bool) -> Result<Value, Box<dyn StdError + Send + Sync>> {
    let operations: Vec<Value> = groups.iter().enumerate()
        .flat_map(|(doc, pages)| pages.iter().map(move |page| serde_json::json!({"page": page, "doc": doc})))
        .collect();
    bulk_edit(client, base_url, id, "edit_pdf", serde_json::json!({"operations": operations, "delete_original": delete_original})).await
}

/// Those of `ids` that paperless assigns by itself: with a matching rule, or with its classifier. `endpoint` is `tags`, `document_types`, ...
pub async fn auto_matched(client: &Client, base_url: &str, endpoint: &str, ids: &[u32]) -> Result<Vec<u32>, Box<dyn StdError + Send + Sync>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let url = reqwest::Url::parse_with_params(&format!("{}/api/{}/", base_url, endpoint), &[("id__in", list.as_str()), ("page_size", "100000")])?;
    let response = client.get(url).send().await?;
    let body: Value = if response.status() == reqwest::StatusCode::FORBIDDEN {
        serde_json::json!({"results": []})
    } else {
        response.error_for_status()?.json().await?
    };
    let results: Vec<Value> = body["results"].as_array().ok_or_else(|| format!("{} list without results: {}", endpoint, body))?
        .iter().filter(|r| ids.iter().any(|id| r["id"] == *id)).cloned().collect();
    let hidden: Vec<u32> = ids.iter().copied().filter(|id| !results.iter().any(|r| r["id"] == *id)).collect();
    if !hidden.is_empty() {
        slog_scope::warn!("The token cannot see {} {:?}, so they count as set by hand", endpoint, hidden);
    }
    Ok(results.iter().filter(|r| is_auto_matched(r, &results)).filter_map(|r| r["id"].as_u64()).map(|id| id as u32).collect())
}

/// Paperless's algorithms: 0 never matches, 6 is the classifier, the others compare the text with `match` and never hit when it is empty.
/// Paperless adds a tag's parents with it and drops its children with it, so a parent follows its children among `all`.
fn is_auto_matched(object: &Value, all: &[Value]) -> bool {
    if object["is_inbox_tag"] == true {
        return false;
    }
    let mut children = all.iter().filter(|o| o["parent"].is_u64() && o["parent"] == object["id"]).peekable();
    if children.peek().is_some() {
        return children.all(|child| is_auto_matched(child, all));
    }
    match object["matching_algorithm"].as_u64() {
        None | Some(0) => false,
        Some(6) => true,
        Some(_) => object["match"].as_str().is_some_and(|m| !m.trim().is_empty()),
    }
}

pub async fn patch_document(client: &Client, base_url: &str, id: u32, body: &Value) -> Result<(), Box<dyn StdError + Send + Sync>> {
    let response = client.patch(format!("{}/api/documents/{}/", base_url, id)).json(body).send().await?;
    if let Err(e) = response.error_for_status_ref() {
        return Err(format!("{}: {}", e, response.text().await.unwrap_or_default()).into());
    }
    Ok(())
}

pub async fn add_note(client: &Client, base_url: &str, id: u32, note: &str) -> Result<(), Box<dyn StdError + Send + Sync>> {
    let response = client.post(format!("{}/api/documents/{}/notes/", base_url, id)).json(&serde_json::json!({"note": note})).send().await?;
    if let Err(e) = response.error_for_status_ref() {
        return Err(format!("{}: {}", e, response.text().await.unwrap_or_default()).into());
    }
    Ok(())
}

pub async fn delete_note(client: &Client, base_url: &str, id: u32, note: u64) -> Result<(), Box<dyn StdError + Send + Sync>> {
    client.delete(format!("{}/api/documents/{}/notes/?id={}", base_url, id, note)).send().await?.error_for_status()?;
    Ok(())
}

#[derive(Debug, PartialEq)]
pub enum TaskStatus {
    Done,
    Failed(String),
    Running,
    /// The token may not read the task, or paperless has no such task.
    Unknown,
}

/// Reads a task's status from `/api/tasks/?task_id=`, which answers with a list or a page of results.
pub fn task_status(body: &Value, task_id: &str) -> TaskStatus {
    let tasks = body.get("results").unwrap_or(body).as_array();
    let task = tasks.and_then(|t| t.iter().find(|t| t.get("task_id").and_then(Value::as_str) == Some(task_id)));
    let status = task.and_then(|t| t.get("status")).and_then(Value::as_str).unwrap_or_default().to_lowercase();
    match status.as_str() {
        "success" => TaskStatus::Done,
        "failure" | "revoked" => {
            let result = task.and_then(|t| t.get("result_data").or_else(|| t.get("result"))).cloned().unwrap_or_default();
            TaskStatus::Failed(format!("{}: {}", status, result))
        }
        _ if task.is_none() => TaskStatus::Unknown,
        _ => TaskStatus::Running,
    }
}

/// Polls a paperless task until it ends or the timeout passes; a zero timeout polls once.
pub async fn wait_for_task(client: &Client, base_url: &str, task_id: &str, timeout: std::time::Duration) -> TaskStatus {
    let url = match reqwest::Url::parse_with_params(&format!("{}/api/tasks/", base_url), &[("task_id", task_id)]) {
        Ok(url) => url,
        Err(e) => return TaskStatus::Failed(e.to_string()),
    };
    let start = std::time::Instant::now();
    let mut last = TaskStatus::Running;
    loop {
        match client.get(url.clone()).timeout(std::time::Duration::from_secs(30)).send().await {
            Ok(response) if [401, 403, 404].contains(&response.status().as_u16()) => {
                slog_scope::warn!("Reading paperless task {} failed: {}", task_id, response.status());
                return TaskStatus::Unknown;
            }
            Ok(response) => match task_status(&response.json().await.unwrap_or_default(), task_id) {
                status @ (TaskStatus::Running | TaskStatus::Unknown) => last = status,
                ended => return ended,
            },
            Err(e) => slog_scope::warn!("Reading paperless task {} failed, retrying: {}", task_id, e),
        }
        if start.elapsed() >= timeout {
            return last;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

pub async fn query_custom_fields(
    client: &Client,
    base_url: &str,
) -> Result<Vec<Field>, Box<dyn std::error::Error>> {
    slog_scope::info!("Fetching custom fields from paperless at {}", base_url);
    let res = client
        .get(reqwest::Url::parse_with_params(&format!("{}/api/custom_fields/", base_url), &[("page_size", "100000")])?)
        .send()
        .await?;

    let response_result = res.error_for_status();
    match response_result {
        Ok(data) => {
            let body = data.text().await?;
            slog_scope::debug!("Response from server while fetching documents: {}", body);

            // Remove the "Document content: " prefix
            let json = body.trim_start_matches("Field: ");
            let data: Result<Response<Field>, _> = serde_json::from_str(json);
            match data {
                Ok(data) => {
                    slog_scope::info!("Fields: {:?}", data.results);
                    Ok(data.results)
                }
                Err(e) => {
                    let column = e.column();
                    let start = (column as isize - 30).max(0) as usize;
                    let end = (column + 30).min(json.len());
                    slog_scope::error!("Error occured parsing custom fields: {}", e);
                    slog_scope::error!("Error at column {}: {}", column, &json[start..end]);
                    slog_scope::debug!("Error occured in json {}", &json);
                    Err(e.into())
                }
            }
        }
        Err(e) => {
            slog_scope::error!("Error retrieving custom fields: {}", e);
            Err(e.into())
        }
    }
}

pub async fn get_default_fields(
    client: &Client,
    base_url: &str,
    endpoint: PaperlessDefaultFieldType,
) -> Result<Vec<DefaultField>, Box<dyn std::error::Error>>
{
    slog_scope::info!("Fetching custom fields from paperless at {}", base_url);
    let res = client
        .get(format!("{}/api/{}/", base_url, endpoint.to_string()))
        .send()
        .await?;

    let response_result = res.error_for_status();
    match response_result {
        Ok(data) => {
            let body = data.text().await?;
            slog_scope::debug!("Response from server while fetching documents: {}", body);

            // Remove the "Field: " prefix if necessary
            let json = body.trim_start_matches("Field: ");
            let data: Result<Response<DefaultField>, _> = serde_json::from_str(json);
            match data {
                Ok(data) => {
                    slog_scope::info!("{}: {:?}", endpoint.to_string(), data.results);
                    Ok(data.results)
                }
                Err(e) => {
                    let column = e.column();
                    let start = (column as isize - 30).max(0) as usize;
                    let end = (column + 30).min(json.len());
                    slog_scope::error!("Error occurred parsing custom fields: {}", e);
                    slog_scope::error!("Error at column {}: {}", column, &json[start..end]);
                    slog_scope::debug!("Error occurred in json {}", &json);
                    Err(e.into())
                }
            }
        }
        Err(e) => {
            slog_scope::error!("Error retrieving custom fields: {}", e);
            Err(e.into())
        }
    }
}
pub async fn update_document_fields(
    client: &Client,
    document: &Document,
    fields: &Vec<Field>,
    metadata: &HashMap<String, Option<Value>>,
    base_url: &str,
    mode: Mode,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut custom_fields = Vec::new();

    // Use `if let` to conditionally execute code if the 'tagged' field is found.
    let field = match fields.iter().find(|&f| f.name == "tagged") {
        Some(field) => field,
        None => {
            slog_scope::error!("{} field not found in the provided fields.", "'tagged'");
            return Err(Box::new(fmt::Error::default())); // Use a standard library error type like fmt::Error.
        }
    };

    let tagged_field = CustomField {
        field: field.id,
        value: Some(serde_json::json!(true)),
    };

    // Add this tagged_field to your custom_fields collection or use it as needed.
    custom_fields.push(tagged_field);

    let mut entries: Vec<_> = metadata.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    for (key, value) in entries {
        if key == "title" || key.eq_ignore_ascii_case("tagged") {
            continue;
        }

        if let Some(field) = fields.iter().find(|f| f.name == *key) {
            let custom_field = convert_field_to_custom_field(value, field);
            custom_fields.push(custom_field);
        } else {
            if matches!(mode, Mode::Create) {
                // `fields` is read once per run: a field created for an earlier document is only in paperless.
                match find_custom_field(client, base_url, key).await {
                    Ok(Some(field)) => {
                        custom_fields.push(convert_field_to_custom_field(value, &field));
                        continue;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        slog_scope::error!("Error looking up custom field {}: {}, skipping...", key, e);
                        continue;
                    }
                }
                slog_scope::info!("Creating field: {}", key);
                let create = |data_type: &str| CreateField { name: key.clone(), data_type: data_type.to_string(), default_value: None };
                // longtext has no length limit; older paperless versions only know string.
                let created = match create_custom_field(client, &create("longtext"), base_url).await {
                    Err(e) if e.downcast_ref::<reqwest::Error>().and_then(|e| e.status()) == Some(reqwest::StatusCode::BAD_REQUEST) => {
                        slog_scope::warn!("Creating {} as longtext failed ({}), trying string", key, e);
                        create_custom_field(client, &create("string"), base_url).await
                    }
                    other => other,
                };
                match created
                {
                    Ok(new_field) => {
                        let custom_field = convert_field_to_custom_field(value, &new_field);
                        custom_fields.push(custom_field)
                    }
                    Err(e) => {
                        slog_scope::error!("Error: {} creating custom field: {}, skipping...",e, key)
                    }
                }
            }
        }
    }
    // One entry per field: keys differing only in case resolve to the same field, and `tagged` (first) wins.
    let mut seen = std::collections::HashSet::new();
    custom_fields.retain(|c| seen.insert(c.field));

    let mut payload = serde_json::Map::new();

    payload.insert("custom_fields".to_string(), serde_json::json!(merge_custom_fields(&document.custom_fields, custom_fields)));
    if let Some(value) = metadata.get("title").and_then(|v| v.as_ref().and_then(|v| v.as_str())) {
        payload.insert("title".to_string(), serde_json::json!(value.chars().take(128).collect::<String>()));
    }
    if payload.is_empty() {
        slog_scope::warn!("{}", "payload is empty, not updating fields");
        return Err(Box::new(fmt::Error::default())); // Use a standard library error type like fmt::Error.
    }
    let document_id = document.id;
    let url = format!("{}/api/documents/{}/", base_url, document_id);
    slog_scope::info!("Updating document with ID: {}", document_id);
    slog_scope::debug!("Request Payload: {}", map_to_string(&payload));

    for (key, value) in &payload {
        slog_scope::debug!("{}: {}", key, value);
    }
    let res = client.patch(&url).json(&payload).send().await?;
    let response_result = res.error_for_status();
    match response_result {
        Ok(data) => {
            let body = data.text().await?;
            slog_scope::trace!("{}", body);
            slog_scope::info!("Document with ID: {} successfully updated", document_id);
            Ok(())
        }
        Err(e) => {
            slog_scope::error!("Error while updating document fields: {}", e);
            Err(e.into())
        }
    }
}

/// This function update the default fields like tags, correspondents and document_types in paperless
/// it is checked if a field exists on the server and if not, it is created
/// 
pub async fn update_document_default_fields(
    client: &Client,
    document: &Document,
    fields: &Vec<DefaultField>,
    data: Vec<String>,
    base_url: &str,
    endpoint: PaperlessDefaultFieldType,
    mode: Mode,
) -> Option<Box<dyn std::error::Error>> {
    let mut default_field_ids = Vec::new();

    for value in data {

        if let Some(field) = fields.iter().find(|&f| normalize_string(&*f.name) == normalize_string(&*value)) {
            default_field_ids.extend(field.id);
        } else {
            if matches!(mode, Mode::Create) {
                slog_scope::info!("Creating {}: {}", endpoint.to_string(), value);
                let create_field = DefaultField {
                    id: None,
                    name: value.clone(),
                    slug: value.clone(),
                    matching_algorithm: 6,
                };
                match create_default_field(client, &create_field, base_url, endpoint).await
                {
                    Ok(new_field) => {
                        default_field_ids.extend(new_field.id)
                    }
                    Err(e) => {
                        slog_scope::error!("Error: {} creating custom field: {}, skipping...",e, value)
                    }
                }
            }
        }
    }

    let Some(payload) = default_field_payload(endpoint, document, default_field_ids) else {
        slog_scope::warn!("No {} matched, not updating document {}", endpoint.to_string(), document.id);
        return None;
    };
    let url = format!("{}/api/documents/{}/", base_url, document.id);
    slog_scope::info!("Updating document with ID: {}", document.id);
    slog_scope::debug!("Request Payload: {}", map_to_string(&payload));

    match client.patch(&url).json(&payload).send().await.and_then(|r| r.error_for_status()) {
        Ok(_) => {
            slog_scope::info!("Document with ID: {} successfully updated", document.id);
            None
        }
        Err(e) => {
            slog_scope::error!("Error while updating document fields: {}", e);
            Some(Box::new(e))
        }
    }
}

/// Tags are merged into the document's tags; document type and correspondent take the first id.
fn default_field_payload(endpoint: PaperlessDefaultFieldType, document: &Document, ids: Vec<u32>) -> Option<Map<String, Value>> {
    let first = *ids.first()?;
    let (key, value) = match endpoint {
        PaperlessDefaultFieldType::Tag => {
            let mut tags = document.tags.clone();
            for id in ids {
                if !tags.contains(&id) {
                    tags.push(id);
                }
            }
            ("tags", serde_json::json!(tags))
        }
        PaperlessDefaultFieldType::DocumentType => ("document_type", serde_json::json!(first)),
        PaperlessDefaultFieldType::Correspondent => ("correspondent", serde_json::json!(first)),
    };
    Some(Map::from_iter([(key.to_string(), value)]))
}

/// Keeps the document's existing custom fields; a field in `new` replaces the existing one with the same id.
fn merge_custom_fields(existing: &[CustomField], new: Vec<CustomField>) -> Vec<CustomField> {
    let mut merged: Vec<CustomField> = existing.iter().filter(|e| !new.iter().any(|n| n.field == e.field)).cloned().collect();
    merged.extend(new);
    merged
}

/// A value for a text field doclytics created: the LLM may answer with a number or a list.
fn text_value(value: &Option<Value>) -> Option<Value> {
    value.as_ref().filter(|v| !v.is_null()).map(|v| match v {
        Value::String(_) => v.clone(),
        other => Value::String(other.to_string()),
    })
}

fn convert_field_to_custom_field(value: &Option<Value>, field: &Field) -> CustomField {
    let value = match field.data_type.as_str() {
        "longtext" => text_value(value),
        // paperless rejects a string field value over 128 characters, and with it the whole update.
        "string" => text_value(value).map(|v| Value::String(v.as_str().unwrap_or_default().chars().take(128).collect())),
        _ => value.as_ref().cloned(),
    };
    CustomField { field: field.id, value }
}

async fn find_custom_field(client: &Client, base_url: &str, name: &str) -> Result<Option<Field>, Box<dyn std::error::Error>> {
    let body = client
        .get(reqwest::Url::parse_with_params(&format!("{}/api/custom_fields/", base_url), &[("name__iexact", name), ("page_size", "100000")])?)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let data: Response<Field> = serde_json::from_str(&body)?;
    Ok(data.results.into_iter().find(|f| f.name == name))
}

#[derive(Serialize, Deserialize, Debug)]
pub struct CreateField {
    name: String,
    default_value: Option<String>,
    data_type: String,
}

pub async fn create_custom_field(
    client: &Client,
    field: &CreateField,
    base_url: &str,
) -> Result<Field, Box<dyn std::error::Error>> {
    // Define the URL for creating a custom field
    let url = format!("{}/api/custom_fields/", base_url);


    // Send the request to create the custom field
    let res = client.post(&url).json(&field).send().await?;
    let response_result = res.error_for_status();
    match response_result {
        Ok(data) => {
            let body = data.text().await?;
            slog_scope::trace!("{}", body);
            match serde_json::from_str::<Field>(&body) {
                Ok(field) => Ok(field),
                Err(e) => {
                    slog_scope::debug!("Creating field response: {}", body);
                    slog_scope::error!("Error parsing response from new field: {}", e);
                    Err(e.into())
                }
            }
        }
        Err(e) => {
            slog_scope::error!("Error creating custom field: {}", e);
            Err(e.into())
        }
    }
}
pub async fn create_default_field(
    client: &Client,
    field: &DefaultField,
    base_url: &str,
    endpoint: PaperlessDefaultFieldType,
) -> Result<DefaultField, Box<dyn std::error::Error>> {
    // Define the URL for creating a custom field
    let url = format!("{}/api/{}/", base_url, endpoint.to_string());


    // Send the request to create the custom field
    let res = client.post(&url).json(&field).send().await?;
    let response_result = res.error_for_status();
    match response_result {
        Ok(data) => {
            let body = data.text().await?;
            slog_scope::trace!("{}", body);
            let field: Result<DefaultField, _> = serde_json::from_str(&body);
            match field {
                Ok(field) => {
                    Ok(field) // TODO: improve
                }
                Err(e) => {
                    slog_scope::debug!("Creating field response: {}", body);
                    slog_scope::error!("Error parsing response from new field: {}", e);
                    Err(e.into())
                }
            }
        }
        Err(e) => {
            slog_scope::error!("Error creating custom field: {}", e);
            Err(e.into())
        }
    }
}
fn map_to_string(map: &Map<String, Value>) -> String {
    map.iter()
        .map(|(key, value)| format!("{}: {}", key, value))
        .collect::<Vec<String>>()
        .join(", ")
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_url_asks_for_untagged_documents_by_default() {
        let url = documents_url("https://p", None, true).unwrap();
        assert_eq!(url.query_pairs().collect::<Vec<_>>(), vec![("custom_field_query".into(), r#"["NOT",["tagged","exact",true]]"#.into())]);
        assert_eq!(documents_url("https://p", None, false).unwrap().query_pairs().count(), 0);
        let url = documents_url("https://p", Some("tag:inbox & more"), true).unwrap();
        assert_eq!(url.query_pairs().collect::<Vec<_>>(), vec![("query".into(), "tag:inbox & more".into()), ("custom_field_query".into(), r#"["NOT",["tagged","exact",true]]"#.into())]);
    }

    #[test]
    fn task_status_reads_list_and_page() {
        let page = serde_json::json!({"count": 1, "results": [{"task_id": "a", "status": "success"}]});
        assert_eq!(task_status(&page, "a"), TaskStatus::Done);
        assert_eq!(task_status(&serde_json::json!([{"task_id": "a", "status": "SUCCESS"}]), "a"), TaskStatus::Done);
        assert_eq!(task_status(&serde_json::json!([{"task_id": "a", "status": "started"}]), "a"), TaskStatus::Running);
        assert_eq!(task_status(&serde_json::json!({"count": 0, "results": []}), "a"), TaskStatus::Unknown);
        assert_eq!(task_status(&serde_json::json!([{"task_id": "b", "status": "success"}, {"task_id": "a", "status": "pending"}]), "a"), TaskStatus::Running);
        assert_eq!(task_status(&serde_json::json!([{"task_id": "a", "status": "failure", "result_data": "bad pdf"}]), "a"), TaskStatus::Failed("failure: \"bad pdf\"".into()));
    }

    fn doc(tags: Vec<u32>, custom_fields: Value) -> Document {
        serde_json::from_value(serde_json::json!({
            "id": 1, "correspondent": 9, "document_type": 8, "storage_path": null, "title": "t",
            "content": "", "created": "", "created_date": null, "modified": "", "added": "",
            "archive_serial_number": null, "original_file_name": null, "archived_file_name": null,
            "owner": null, "notes": [], "tags": tags, "user_can_change": true,
            "custom_fields": custom_fields
        })).unwrap()
    }

    #[test]
    fn parses_paperless_3_custom_fields_response_without_all() {
        let json = r#"{"count":1,"next":null,"previous":null,"results":[{"id":1,"name":"tagged","data_type":"boolean","extra_data":{"select_options":[],"default_currency":null},"document_count":63}]}"#;
        let data: Response<Field> = serde_json::from_str(json).unwrap();
        assert_eq!(data.results[0].name, "tagged");
    }

    #[test]
    fn values_for_created_text_fields_are_strings() {
        assert_eq!(text_value(&Some(serde_json::json!(2))), Some(serde_json::json!("2")));
        assert_eq!(text_value(&Some(serde_json::json!("a"))), Some(serde_json::json!("a")));
        assert_eq!(text_value(&Some(Value::Null)), None);
        assert_eq!(text_value(&None), None);
    }

    #[test]
    fn values_follow_the_field_type() {
        let field = |t: &str| Field { id: 1, name: "x".into(), data_type: t.into() };
        let list = Some(serde_json::json!([12]));
        assert_eq!(convert_field_to_custom_field(&list, &field("longtext")).value, Some(serde_json::json!("[12]")));
        assert_eq!(convert_field_to_custom_field(&list, &field("documentlink")).value, list);
        let long = Some(serde_json::json!("x".repeat(200)));
        assert_eq!(convert_field_to_custom_field(&long, &field("string")).value.unwrap().as_str().unwrap().len(), 128);
    }

    #[test]
    fn created_custom_field_is_a_single_object() {
        let json = r#"{"id":7,"name":"topic","data_type":"string","extra_data":{},"document_count":0}"#;
        assert_eq!(serde_json::from_str::<Field>(json).unwrap().id, 7);
    }

    #[test]
    fn tags_are_merged_into_existing_tags() {
        let d = doc(vec![1, 2], serde_json::json!([]));
        let p = default_field_payload(PaperlessDefaultFieldType::Tag, &d, vec![2, 3, 3]).unwrap();
        assert_eq!(Value::Object(p), serde_json::json!({"tags": [1, 2, 3]}));
    }

    #[test]
    fn only_rules_that_can_match_count_as_auto_matched() {
        let auto = |algorithm: u8, pattern: &str| is_auto_matched(&serde_json::json!({"id": 1, "matching_algorithm": algorithm, "match": pattern}), &[]);
        assert!(auto(4, "Rechnung") && auto(1, "invoice") && auto(6, ""));
        assert!(!auto(0, "Rechnung") && !auto(1, ""));
        assert!(!is_auto_matched(&serde_json::json!({"id": 1, "matching_algorithm": 6, "match": "", "is_inbox_tag": true}), &[]));
    }

    #[test]
    fn parent_tags_follow_their_children() {
        let tag = |id: u32, parent: Option<u32>, algorithm: u8| serde_json::json!({"id": id, "parent": parent, "matching_algorithm": algorithm, "match": "x"});
        let tags = [tag(1, None, 0), tag(2, Some(1), 4), tag(3, None, 4), tag(4, Some(3), 0)];
        let auto: Vec<bool> = tags.iter().map(|t| is_auto_matched(t, &tags)).collect();
        assert_eq!(auto, [true, true, false, false], "1 came with 2; removing 3 would remove 4, set by hand");
        let inbox = serde_json::json!({"id": 1, "parent": null, "matching_algorithm": 0, "match": "", "is_inbox_tag": true});
        assert!(!is_auto_matched(&inbox, &tags), "an inbox tag stays, whatever its children");
    }

    #[test]
    fn document_type_and_correspondent_use_singular_fields_with_one_id() {
        let d = doc(vec![], serde_json::json!([]));
        let p = default_field_payload(PaperlessDefaultFieldType::DocumentType, &d, vec![5, 6]).unwrap();
        assert_eq!(Value::Object(p), serde_json::json!({"document_type": 5}));
        let p = default_field_payload(PaperlessDefaultFieldType::Correspondent, &d, vec![7]).unwrap();
        assert_eq!(Value::Object(p), serde_json::json!({"correspondent": 7}));
    }

    #[test]
    fn no_match_sends_no_update() {
        let d = doc(vec![1], serde_json::json!([]));
        assert!(default_field_payload(PaperlessDefaultFieldType::Tag, &d, vec![]).is_none());
        assert!(default_field_payload(PaperlessDefaultFieldType::Correspondent, &d, vec![]).is_none());
    }

    #[test]
    fn existing_custom_fields_are_kept() {
        let d = doc(vec![], serde_json::json!([{"field": 1, "value": "keep"}, {"field": 2, "value": "old"}]));
        let new = vec![
            CustomField { field: 2, value: Some(serde_json::json!("new")) },
            CustomField { field: 3, value: Some(serde_json::json!(true)) },
        ];
        assert_eq!(
            serde_json::json!(merge_custom_fields(&d.custom_fields, new)),
            serde_json::json!([{"field": 1, "value": "keep"}, {"field": 2, "value": "new"}, {"field": 3, "value": true}])
        );
    }
}
