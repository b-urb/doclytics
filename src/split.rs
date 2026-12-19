use reqwest::Client;
use serde_json::Value;
use crate::blank_pages::read_pages;
use crate::config::{action, Action};
use crate::llm_api::{generate_response, LlmClient};
use crate::paperless::{add_note, get_document, split_document, update_document_fields, wait_for_task, TaskStatus};
use crate::prompt::{head, page_room};
use crate::{extract_json_object, Document, Field, Mode};

const MAX_PAGES: usize = 30;
const PAGE_EXCERPT_CHARS: usize = 1500;
const SPLIT_TASK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// Start of the note doclytics leaves on a document it splits. The parts do not inherit notes, so it marks the original only.
const SPLIT_NOTE: &str = "doclytics: split into pages ";

pub enum Outcome {
    /// Split, or its split still runs: no further processing now.
    Handled,
    /// Not split: process the document as read.
    Unchanged,
    /// Not split after a wait: process this fresh copy, which keeps changes made meanwhile.
    Reread(Document),
}

/// The latest split note on the document, with the id of paperless's split task when it named one.
pub fn split_note(document: &Document) -> Option<Option<String>> {
    let note = document.notes.iter()
        .filter(|n| n.get("note").and_then(Value::as_str).is_some_and(|t| t.starts_with(SPLIT_NOTE)))
        .max_by_key(|n| n.get("id").and_then(Value::as_u64).unwrap_or(0))?;
    let text = note.get("note").and_then(Value::as_str).unwrap_or_default();
    Some(text.split_once("(task ").and_then(|(_, rest)| rest.strip_suffix(')')).map(str::to_string))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub split: Action,
    pub delete_original: bool,
}

impl Config {
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let split = action(&var, "DOCLYTICS_SPLIT_DOCUMENTS")?;
        let delete_original = match action(&var, "DOCLYTICS_SPLIT_DELETE_ORIGINAL") {
            Ok(Action::Off) => false,
            Ok(Action::On) => true,
            _ => return Err(format!("DOCLYTICS_SPLIT_DELETE_ORIGINAL must be true or false, got {:?}", var("DOCLYTICS_SPLIT_DELETE_ORIGINAL").unwrap_or_default())),
        };
        Ok(Config { split, delete_original })
    }
}

pub fn prompt(texts: &[String], context: Option<usize>) -> Result<String, String> {
    let mut prompt = format!(
        "The following text was read from one scanned PDF with {} pages. It may hold several separate documents \
        (letters, invoices, contracts, ...) that were scanned together. Decide which pages belong to which document. \
        A cover letter belongs with the pages it encloses or refers to (an invoice, a certificate, terms), \
        and an attachment stays with the letter it belongs to. \
        Answer only with a JSON array of arrays of page numbers, one inner array per document, in page order, \
        covering every page exactly once, for example [[1,2],[3]]. If all pages belong to one document, answer [[1,...,{}]]. \
        No other text.\n",
        texts.len(), texts.len()
    );
    let headers: String = (1..=texts.len()).map(|n| page_header(n) + "\n").collect();
    let room = page_room(&(prompt.clone() + &headers), texts.len(), context)?;
    for (i, text) in texts.iter().enumerate() {
        let excerpt: String = text.trim_start().chars().take(PAGE_EXCERPT_CHARS).collect();
        let excerpt = room.map_or(excerpt.as_str(), |room| head(&excerpt, room));
        prompt.push_str(&format!("{}{}\n", page_header(i + 1), excerpt.trim()));
    }
    Ok(prompt)
}

fn page_header(page: usize) -> String {
    format!("\n=== Page {} ===\n", page)
}

pub fn page_groups(answer: &str, page_count: usize) -> Result<Vec<Vec<u32>>, String> {
    let json = extract_json_object(answer)?;
    let groups: Vec<Vec<u32>> = serde_json::from_str(&json).map_err(|e| format!("not an array of page number arrays: {}", e))?;
    let pages: Vec<u32> = groups.iter().flatten().copied().collect();
    if groups.iter().any(|g| g.is_empty()) || pages != (1..=page_count as u32).collect::<Vec<_>>() {
        return Err(format!("groups {:?} do not cover pages 1-{} once each and in order", groups, page_count));
    }
    Ok(groups)
}

/// Paperless names the parts of a split `<original id>_<first>-<last>.pdf`.
pub fn part_of(original_file_name: &str) -> Option<(u32, u32, u32)> {
    let (id, range) = original_file_name.strip_suffix(".pdf")?.split_once('_')?;
    let (first, last) = range.split_once('-')?;
    let number = |s: &str| if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None };
    Some((number(id)?, number(first)?, number(last)?))
}

/// A part of an earlier split: named like one, its original older, no more pages than the range (blank page removal may drop some).
pub fn is_split_part(document: &Document) -> bool {
    let Some((original, first, last)) = document.original_file_name.as_deref().and_then(part_of) else { return false };
    original < document.id && first <= last && document.page_count.map_or(true, |n| n as u32 <= last - first + 1)
}

/// Marks the original tagged from a fresh read, so changes made while waiting for the split are kept.
async fn tag_original(client: &Client, base_url: &str, fields: &Vec<Field>, id: u32, delete_original: bool) {
    let fresh = match get_document(client, base_url, id).await {
        Ok(fresh) => fresh,
        Err(e) if delete_original && e.downcast_ref::<reqwest::Error>().and_then(reqwest::Error::status) == Some(reqwest::StatusCode::NOT_FOUND) => return,
        Err(e) => {
            slog_scope::error!("Document {}: split, but reading it to mark it tagged failed; a later run processes it without splitting: {}", id, e);
            return;
        }
    };
    if let Err(e) = update_document_fields(client, &fresh, fields, &Default::default(), base_url, Mode::NoCreate).await {
        slog_scope::error!("Document {}: split, but marking it tagged failed; a later run processes it without splitting: {}", id, e);
    }
}

pub fn ranges(groups: &[Vec<u32>]) -> String {
    groups.iter().map(|g| match g.as_slice() {
        [single] => single.to_string(),
        _ => format!("{}-{}", g[0], g[g.len() - 1]),
    }).collect::<Vec<_>>().join(",")
}

pub async fn split_if_multiple(client: &Client, base_url: &str, llm: &LlmClient, model: &str, fields: &Vec<Field>, document: &Document, config: Config) -> Outcome {
    if config.split == Action::Off || document.page_count.unwrap_or(0) < 2 {
        return Outcome::Unchanged;
    }
    let id = document.id;
    if is_split_part(document) {
        slog_scope::info!("Document {}: part of a split of document {}, split check skipped", id, document.original_file_name.as_deref().and_then(part_of).map_or(0, |p| p.0));
        return Outcome::Unchanged;
    }
    if let Some(task) = split_note(document) {
        let status = match task {
            Some(task) => wait_for_task(client, base_url, &task, std::time::Duration::ZERO).await,
            None => TaskStatus::Done,
        };
        match status {
            TaskStatus::Running => {
                slog_scope::info!("Document {}: its split still runs in paperless, skipped for now", id);
                return Outcome::Handled;
            }
            TaskStatus::Failed(_) => slog_scope::info!("Document {}: its earlier split failed in paperless, checking it again", id),
            TaskStatus::Done | TaskStatus::Unknown => {
                slog_scope::info!("Document {}: split earlier (see its note), split check skipped", id);
                return Outcome::Unchanged;
            }
        }
    }
    if document.page_count > Some(MAX_PAGES) {
        slog_scope::info!("Document {}: more than {} pages, split check skipped", id, MAX_PAGES);
        return Outcome::Unchanged;
    }
    let Some(texts) = read_pages(client, base_url, document, "split check").await else { return Outcome::Unchanged };
    let prompt = match prompt(&texts, llm.context_tokens(model).await) {
        Ok(prompt) => prompt,
        Err(e) => {
            slog_scope::warn!("Document {}: split check skipped: {}", id, e);
            return Outcome::Unchanged;
        }
    };
    let answer = match generate_response(llm, model, prompt).await {
        Ok(answer) => answer,
        Err(e) => {
            slog_scope::error!("Document {}: split check failed, LLM error: {}", id, e);
            return Outcome::Unchanged;
        }
    };
    let groups = match page_groups(&answer, texts.len()) {
        Ok(groups) => groups,
        Err(e) => {
            slog_scope::warn!("Document {}: invalid split answer from LLM, nothing changed: {}", id, e);
            slog_scope::debug!("Split answer was: {}", answer);
            return Outcome::Unchanged;
        }
    };
    if groups.len() < 2 {
        slog_scope::debug!("Document {}: one topic, not split", id);
        return Outcome::Unchanged;
    }
    let pages = ranges(&groups);
    if config.split == Action::DryRun {
        slog_scope::info!("Document {}: would split into pages {} (dry run)", id, pages);
        return Outcome::Unchanged;
    }
    let answer = match split_document(client, base_url, id, &pages, config.delete_original).await {
        Ok(answer) => answer,
        Err(e) => {
            slog_scope::error!("Document {}: split into pages {} failed: {}", id, pages, e);
            return Outcome::Unchanged;
        }
    };
    slog_scope::info!("Document {}: split requested into pages {} (delete original: {})", id, pages, config.delete_original);
    let task = answer.get("task_id").and_then(Value::as_str);
    // The note keeps later runs from splitting the original again, or tagging it while the split still runs. The parts do not inherit notes.
    let note = match task {
        Some(task) => format!("{}{} (task {})", SPLIT_NOTE, pages, task),
        None => format!("{}{}", SPLIT_NOTE, pages),
    };
    if let Err(e) = add_note(client, base_url, id, &note).await {
        slog_scope::error!("Document {}: split requested, but leaving its note failed; a later run may split it again: {}", id, e);
    }
    // The parts copy the original's custom fields when paperless's task runs: tagging the original before then would mark them tagged too.
    let status = match task {
        Some(task) => wait_for_task(client, base_url, task, SPLIT_TASK_TIMEOUT).await,
        None if answer.is_object() => TaskStatus::Done, // paperless 2 splits within the request
        None => TaskStatus::Running,
    };
    match status {
        TaskStatus::Done => {
            tag_original(client, base_url, fields, id, config.delete_original).await;
            Outcome::Handled
        }
        TaskStatus::Failed(e) => {
            slog_scope::error!("Document {}: paperless failed to split it into pages {}: {}", id, pages, e);
            match get_document(client, base_url, id).await {
                Ok(fresh) => Outcome::Reread(fresh),
                Err(_) => Outcome::Handled,
            }
        }
        TaskStatus::Running | TaskStatus::Unknown => {
            slog_scope::warn!("Document {}: split not seen to finish within {}s; the original stays untagged until a later run processes it", id, SPLIT_TASK_TIMEOUT.as_secs());
            Outcome::Handled
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blank_pages::page_texts;
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, Object, Stream};

    fn pdf(pages: &[&str]) -> Vec<u8> {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {"Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"});
        let resources_id = doc.add_object(dictionary! {"Font" => dictionary! {"F1" => font_id}});
        let kids: Vec<Object> = pages.iter().map(|text| {
            let mut operations = vec![Operation::new("BT", vec![]), Operation::new("Tf", vec!["F1".into(), 12.into()]), Operation::new("Td", vec![50.into(), 750.into()])];
            for line in text.lines() {
                operations.push(Operation::new("Tj", vec![Object::string_literal(line)]));
                operations.push(Operation::new("Td", vec![0.into(), (-14).into()]));
            }
            operations.push(Operation::new("ET", vec![]));
            let content_id = doc.add_object(Stream::new(dictionary! {}, Content { operations }.encode().unwrap()));
            doc.add_object(dictionary! {"Type" => "Page", "Parent" => pages_id, "Contents" => content_id}).into()
        }).collect();
        let count = kids.len() as i64;
        doc.objects.insert(pages_id, dictionary! {"Type" => "Pages", "Kids" => kids, "Count" => count, "Resources" => resources_id, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()]}.into());
        let catalog_id = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages_id});
        doc.trailer.set("Root", catalog_id);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn two_letters_in_one_pdf_split_into_their_pages() {
        let scan = pdf(&[
            "Stadtwerke Musterstadt\nInvoice 2026-114 for electricity\nAmount due: 84.20 EUR",
            "Stadtwerke Musterstadt\nInvoice 2026-114, page 2\nPayment terms: 14 days",
            "Dr. Weber dental practice\nAppointment reminder for 12 January 2027",
        ]);
        let texts = page_texts(&scan).unwrap();
        assert_eq!(texts.len(), 3);
        let long = vec!["Rechnung 2026-114 ".repeat(200); 30];
        let fitted = super::prompt(&long, Some(4096)).unwrap();
        assert!(crate::prompt::tokens(&fitted) <= crate::prompt::budget(4096) && fitted.contains("=== Page 30 ===\nRechnung"));
        let prompt = prompt(&texts, None).unwrap();
        assert!(prompt.contains("=== Page 1 ===\nStadtwerke Musterstadt") && prompt.contains("=== Page 3 ===\nDr. Weber"), "{}", prompt);
        let groups = page_groups("Here you go:\n```json\n[[1, 2], [3]]\n```", texts.len()).unwrap();
        assert_eq!(ranges(&groups), "1-2,3");
    }

    #[test]
    fn split_parts_are_recognised_by_file_name() {
        let doc = |id: u32, name: &str, pages: usize| -> Document {
            serde_json::from_value(serde_json::json!({
                "id": id, "correspondent": null, "document_type": null, "storage_path": null, "title": "t", "content": "",
                "created": "", "created_date": null, "modified": "", "added": "", "archive_serial_number": null,
                "original_file_name": name, "archived_file_name": null, "owner": null, "notes": [], "tags": [],
                "custom_fields": [], "page_count": pages, "user_can_change": true
            })).unwrap()
        };
        assert!(is_split_part(&doc(1088, "1085_3-5.pdf", 3)));
        assert!(is_split_part(&doc(1086, "1085_1-1.pdf", 1)));
        assert!(is_split_part(&doc(1088, "1085_3-5.pdf", 2)), "a blank page removed from the part");
        assert!(!is_split_part(&doc(1088, "1085_3-5.pdf", 4)), "more pages than the range");
        assert!(!is_split_part(&doc(40, "2024_05-17.pdf", 6)), "a date-named scan is no part");
        assert!(!is_split_part(&doc(40, "20240115_1-2.pdf", 2)), "the original must be older");
        assert!(!is_split_part(&doc(1088, "1085_5-3.pdf", 3)));
        assert!(!is_split_part(&doc(1088, "2026-12-18-07-51-15.pdf", 3)));
        assert!(!is_split_part(&doc(1088, "1085_3-5.png", 3)));
        assert_eq!(part_of("1085_+3-5.pdf"), None);
    }

    #[test]
    fn split_note_marks_the_original() {
        let mut doc: Document = serde_json::from_value(serde_json::json!({
            "id": 1, "correspondent": null, "document_type": null, "storage_path": null, "title": "t", "content": "",
            "created": "", "created_date": null, "modified": "", "added": "", "archive_serial_number": null,
            "original_file_name": null, "archived_file_name": null, "owner": null, "tags": [], "custom_fields": [],
            "user_can_change": true,
            "notes": [{"id": 3, "note": "call back", "created": "2026-12-18T08:00:00Z", "user": {"id": 1, "username": "bu"}}]
        })).unwrap();
        assert_eq!(split_note(&doc), None);
        doc.notes.push(serde_json::json!({"id": 4, "note": "doclytics: split into pages 1,2,3-5"}));
        assert_eq!(split_note(&doc), Some(None));
        doc.notes.push(serde_json::json!({"id": 9, "note": "doclytics: split into pages 1,2-5 (task 7ead17b1-bdf8)"}));
        assert_eq!(split_note(&doc), Some(Some("7ead17b1-bdf8".to_string())), "the latest note wins");
    }

    #[test]
    fn invalid_answers_are_rejected() {
        for answer in ["[[1,3],[2]]", "[[1],[3]]", "[[1,2],[2,3]]", "[[1,2,3,4]]", "[[0,1,2]]", "[[1,2],[]]", "[1,2,3]", "{\"pages\": 1}", "[[\"1\"]]", "no idea", "[[-1,2,3]]"] {
            assert!(page_groups(answer, 3).is_err(), "{} was accepted", answer);
        }
        assert_eq!(page_groups("[[1,2,3]]", 3).unwrap().len(), 1);
        assert_eq!(ranges(&page_groups("[[1],[2],[3]]", 3).unwrap()), "1,2,3");
    }

    #[test]
    fn config_parses_flags() {
        let config = |pairs: &[(&str, &str)]| {
            let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            Config::from_vars(move |k| pairs.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()))
        };
        assert_eq!(config(&[]).unwrap(), Config { split: Action::Off, delete_original: false });
        assert_eq!(config(&[("DOCLYTICS_SPLIT_DOCUMENTS", "dry-run"), ("DOCLYTICS_SPLIT_DELETE_ORIGINAL", "true")]).unwrap(), Config { split: Action::DryRun, delete_original: true });
        assert!(config(&[("DOCLYTICS_SPLIT_DOCUMENTS", "maybe")]).is_err());
        assert!(config(&[("DOCLYTICS_SPLIT_DELETE_ORIGINAL", "dry-run")]).is_err());
    }
}
