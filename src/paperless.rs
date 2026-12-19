use reqwest::Client;
use serde::de::{DeserializeOwned, StdError};
use serde::Deserialize;
use serde_json::{json, Value};
use crate::extract::{Answer, DefaultField, Mode, Modes};
use crate::{CustomField, Document, Field, Response};

#[derive(Deserialize, Debug, Clone)]
pub struct Named {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub is_inbox_tag: bool,
}

/// Paperless's custom fields, tags, document types and correspondents: read once per run, extended when doclytics creates one.
pub struct Library {
    pub fields: Vec<Field>,
    pub tags: Vec<Named>,
    pub document_types: Vec<Named>,
    pub correspondents: Vec<Named>,
    /// Tags that mark unread documents: they say nothing about the content, so they are neither offered nor set.
    pub inbox: Vec<Named>,
}

impl Library {
    pub async fn load(client: &Client, base_url: &str, fields: Vec<Field>, modes: &Modes) -> Result<Self, Box<dyn std::error::Error>> {
        let names = async |mode: Mode, endpoint: &str| if mode == Mode::Off { Ok(Vec::new()) } else { get_all::<Named>(client, base_url, endpoint).await };
        let (inbox, tags) = names(modes.tags, "tags").await?.into_iter().partition(|t| t.is_inbox_tag);
        Ok(Library {
            fields,
            tags,
            inbox,
            document_types: names(modes.document_type, "document_types").await?,
            correspondents: names(modes.correspondent, "correspondents").await?,
        })
    }

    pub async fn create_fields(&mut self, client: &Client, base_url: &str, missing: Vec<&DefaultField>) {
        for field in missing {
            slog_scope::info!("Creating custom field {} ({})", field.name, field.data_type);
            let mut created = create::<Field>(client, base_url, "custom_fields", &default_field_body(field)).await;
            if created.is_err() && !field.options.is_empty() {
                // Before 2.15 paperless took the options as plain strings.
                let body = json!({"name": field.name, "data_type": field.data_type, "extra_data": {"select_options": field.options}});
                created = create(client, base_url, "custom_fields", &body).await.or(created);
            }
            match created {
                Ok(created) => self.fields.push(created),
                Err(e) => slog_scope::error!("Creating custom field {} failed, left out: {}", field.name, e),
            }
        }
    }
}

pub fn default_field_body(field: &DefaultField) -> Value {
    let mut body = json!({"name": field.name, "data_type": field.data_type});
    if !field.options.is_empty() {
        body["extra_data"] = json!({"select_options": field.options.iter().map(|o| json!({"label": o})).collect::<Vec<_>>()});
    }
    body
}

fn normalize(name: &str) -> String {
    name.chars().filter(|c| !c.is_whitespace() && !"-_.,".contains(*c)).flat_map(char::to_lowercase).collect()
}

/// The entry with this name, else the one that differs only in case, spaces or one of `-_.,`.
pub fn find<'a>(names: &'a [Named], name: &str) -> Option<&'a Named> {
    let wanted = normalize(name);
    names.iter().find(|n| n.name == name).or_else(|| names.iter().find(|n| !wanted.is_empty() && normalize(&n.name) == wanted))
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

pub async fn download_archive(client: &Client, base_url: &str, id: u32) -> Result<Vec<u8>, Box<dyn StdError + Send + Sync>> {
    let response = client.get(format!("{}/api/documents/{}/download/", base_url, id)).send().await?;
    Ok(response.error_for_status()?.bytes().await?.to_vec())
}

pub async fn delete_pages(client: &Client, base_url: &str, id: u32, pages: &[u32]) -> Result<(), Box<dyn StdError + Send + Sync>> {
    let body = serde_json::json!({"documents": [id], "method": "delete_pages", "parameters": {"pages": pages}});
    let response = client.post(format!("{}/api/documents/bulk_edit/", base_url)).json(&body).send().await?;
    if let Err(e) = response.error_for_status_ref() {
        return Err(format!("{}: {}", e, response.text().await.unwrap_or_default()).into());
    }
    Ok(())
}

/// Returns paperless's answer: `task_id` when it queued the split (paperless 3), Null when the answer could not be read.
pub async fn split_document(client: &Client, base_url: &str, id: u32, pages: &str, delete_originals: bool) -> Result<Value, Box<dyn StdError + Send + Sync>> {
    let body = serde_json::json!({"documents": [id], "method": "split", "parameters": {"pages": pages, "delete_originals": delete_originals}});
    let response = client.post(format!("{}/api/documents/bulk_edit/", base_url)).json(&body).send().await?;
    if let Err(e) = response.error_for_status_ref() {
        return Err(format!("{}: {}", e, response.text().await.unwrap_or_default()).into());
    }
    Ok(response.json().await.unwrap_or_default())
}

pub async fn add_note(client: &Client, base_url: &str, id: u32, note: &str) -> Result<(), Box<dyn StdError + Send + Sync>> {
    let response = client.post(format!("{}/api/documents/{}/notes/", base_url, id)).json(&serde_json::json!({"note": note})).send().await?;
    if let Err(e) = response.error_for_status_ref() {
        return Err(format!("{}: {}", e, response.text().await.unwrap_or_default()).into());
    }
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

/// All entries of a paperless list endpoint; 100000 is paperless's largest page size.
pub async fn get_all<T: DeserializeOwned>(client: &Client, base_url: &str, endpoint: &str) -> Result<Vec<T>, Box<dyn std::error::Error>> {
    let url = reqwest::Url::parse_with_params(&format!("{}/api/{}/", base_url, endpoint), &[("page_size", "100000")])?;
    let body = client.get(url).send().await?.error_for_status()?.text().await?;
    let list: Response<T> = serde_json::from_str(&body).map_err(|e| {
        slog_scope::debug!("Unreadable {} list: {}", endpoint, body);
        format!("cannot read paperless's {} list: {}", endpoint, e)
    })?;
    slog_scope::debug!("Read {} {} from paperless", list.results.len(), endpoint);
    Ok(list.results)
}

async fn create<T: DeserializeOwned>(client: &Client, base_url: &str, endpoint: &str, body: &Value) -> Result<T, Box<dyn std::error::Error>> {
    let response = client.post(format!("{}/api/{}/", base_url, endpoint)).json(body).send().await?;
    if let Err(e) = response.error_for_status_ref() {
        return Err(format!("{}: {}", e, response.text().await.unwrap_or_default()).into());
    }
    Ok(serde_json::from_str(&response.text().await?)?)
}

/// The id for a name; a name paperless does not have yet is created and added to the list.
async fn id_for(client: &Client, base_url: &str, endpoint: &str, names: &mut Vec<Named>, name: &str) -> Option<u32> {
    if let Some(known) = find(names, name) {
        return Some(known.id);
    }
    slog_scope::info!("Creating {}: {}", endpoint, name);
    // 6: paperless learns from its own documents when to assign it.
    match create::<Named>(client, base_url, endpoint, &json!({"name": name, "matching_algorithm": 6})).await {
        Ok(created) => {
            let id = created.id;
            names.push(created);
            Some(id)
        }
        Err(e) => {
            // Someone may have added it since the run read the list.
            *names = get_all(client, base_url, endpoint).await.unwrap_or_else(|_| std::mem::take(names));
            if let Some(known) = find(names, name) {
                return Some(known.id);
            }
            slog_scope::error!("Creating {} {:?} failed, left out: {}", endpoint, name, e);
            None
        }
    }
}

/// Writes the answer and the `tagged` mark in one update, creating what paperless does not have yet (`parse_answer` lets new names through only in `create` mode).
pub async fn write_answer(client: &Client, base_url: &str, library: &mut Library, tagged: u32, document: &Document, answer: Answer) -> Result<(), Box<dyn std::error::Error>> {
    let mut tags = Vec::new();
    for tag in &answer.tags {
        tags.extend(id_for(client, base_url, "tags", &mut library.tags, tag).await);
    }
    let document_type = match &answer.document_type {
        Some(name) => id_for(client, base_url, "document_types", &mut library.document_types, name).await,
        None => None,
    };
    let correspondent = match &answer.correspondent {
        Some(name) => id_for(client, base_url, "correspondents", &mut library.correspondents, name).await,
        None => None,
    };
    update_document(client, base_url, document.id, &payload(document, tagged, &answer, &tags, document_type, correspondent)).await
}

/// Only marks the document as processed.
pub async fn mark_tagged(client: &Client, base_url: &str, tagged: u32, document: &Document) -> Result<(), Box<dyn std::error::Error>> {
    update_document(client, base_url, document.id, &payload(document, tagged, &Answer::default(), &[], None, None)).await
}

/// Tags and custom fields are merged into the document's own; what the answer does not give is left out and stays as it is.
fn payload(document: &Document, tagged: u32, answer: &Answer, tags: &[u32], document_type: Option<u32>, correspondent: Option<u32>) -> Value {
    let mut fields = vec![CustomField { field: tagged, value: Some(json!(true)) }];
    fields.extend(answer.custom_fields.iter().map(|(field, value)| CustomField { field: *field, value: Some(value.clone()) }));
    let mut payload = json!({"custom_fields": merge_custom_fields(&document.custom_fields, fields)});
    if let Some(title) = &answer.title {
        payload["title"] = json!(title);
    }
    let added: Vec<u32> = tags.iter().copied().filter(|t| !document.tags.contains(t)).collect();
    if !added.is_empty() {
        payload["tags"] = json!([document.tags.clone(), added].concat());
    }
    if let Some(id) = document_type {
        payload["document_type"] = json!(id);
    }
    if let Some(id) = correspondent {
        payload["correspondent"] = json!(id);
    }
    payload
}

async fn update_document(client: &Client, base_url: &str, id: u32, payload: &Value) -> Result<(), Box<dyn std::error::Error>> {
    slog_scope::debug!("Document {}: update {}", id, payload);
    let response = client.patch(format!("{}/api/documents/{}/", base_url, id)).json(payload).send().await?;
    if let Err(e) = response.error_for_status_ref() {
        let reason = response.text().await.unwrap_or_default();
        slog_scope::warn!("Document {}: paperless refused the update: {}", id, reason);
        return Err(e.into());
    }
    slog_scope::info!("Document {} successfully updated", id);
    Ok(())
}

/// Keeps the document's existing custom fields; a field in `new` replaces the existing one with the same id.
fn merge_custom_fields(existing: &[CustomField], new: Vec<CustomField>) -> Vec<CustomField> {
    let mut merged: Vec<CustomField> = existing.iter().filter(|e| !new.iter().any(|n| n.field == e.field)).cloned().collect();
    merged.extend(new);
    merged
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
    fn one_payload_merges_tags_and_fields() {
        let d = doc(vec![1, 2], serde_json::json!([{"field": 5, "value": "keep"}, {"field": 6, "value": "old"}]));
        let answer = Answer { title: Some("new".into()), custom_fields: vec![(6, json!("2026-01-02"))], ..Default::default() };
        assert_eq!(payload(&d, 9, &answer, &[2, 3], Some(4), None), json!({
            "title": "new", "tags": [1, 2, 3], "document_type": 4,
            "custom_fields": [{"field": 5, "value": "keep"}, {"field": 9, "value": true}, {"field": 6, "value": "2026-01-02"}]
        }));
        assert_eq!(payload(&d, 9, &Answer::default(), &[], None, None).as_object().unwrap().keys().collect::<Vec<_>>(), vec!["custom_fields"]);
    }

    #[test]
    fn names_match_without_case_and_punctuation() {
        let names: Vec<Named> = ["Statement of account", "C", "C++"].iter().enumerate().map(|(i, n)| Named { id: i as u32, name: n.to_string(), is_inbox_tag: false }).collect();
        assert_eq!(find(&names, "StatementOfAccount").unwrap().id, 0);
        assert_eq!(find(&names, "C++").unwrap().id, 2);
        assert!(find(&names, "--").is_none() && find(&names, "C#").is_none());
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
