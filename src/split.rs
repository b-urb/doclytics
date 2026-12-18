use reqwest::Client;
use serde_json::Value;
use crate::blank_pages::read_pages;
use crate::config::{action, Action};
use crate::llm_api::{generate_response, LlmClient};
use crate::paperless::{get_document, original_file_names, split_document, update_document_fields, wait_for_task, TaskStatus};
use crate::{extract_json_object, Document, Field, Mode};

const MAX_PAGES: usize = 30;
const PAGE_EXCERPT_CHARS: usize = 1500;
const SPLIT_TASK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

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

pub fn prompt(texts: &[String]) -> String {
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
    for (i, text) in texts.iter().enumerate() {
        let excerpt: String = text.chars().take(PAGE_EXCERPT_CHARS).collect();
        prompt.push_str(&format!("\n=== Page {} ===\n{}\n", i + 1, excerpt.trim()));
    }
    prompt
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

/// A part of an earlier split: named like one, its original older, its page count that of the range.
pub fn is_split_part(document: &Document) -> bool {
    let Some((original, first, last)) = document.original_file_name.as_deref().and_then(part_of) else { return false };
    original < document.id && first <= last && document.page_count.map_or(true, |n| n as u32 == last - first + 1)
}

/// Marks the original tagged from a fresh read, so changes made since this run read it are kept.
async fn tag_original(client: &Client, base_url: &str, fields: &Vec<Field>, id: u32) {
    let result = match get_document(client, base_url, id).await {
        Ok(fresh) => update_document_fields(client, &fresh, fields, &Default::default(), base_url, Mode::NoCreate).await.map(|_| ()).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    if let Err(e) = result {
        slog_scope::error!("Document {}: split done but marking the original as tagged failed, a later run does it: {}", id, e);
    }
}

pub fn ranges(groups: &[Vec<u32>]) -> String {
    groups.iter().map(|g| match g.as_slice() {
        [single] => single.to_string(),
        _ => format!("{}-{}", g[0], g[g.len() - 1]),
    }).collect::<Vec<_>>().join(",")
}

/// Returns true when the document needs no further processing now: it was split, its split is still queued, or a split of it already exists.
pub async fn split_if_multiple(client: &Client, base_url: &str, llm: &LlmClient, model: &str, fields: &Vec<Field>, document: &Document, config: Config) -> bool {
    if config.split == Action::Off || document.page_count.unwrap_or(0) < 2 {
        return false;
    }
    let id = document.id;
    if is_split_part(document) {
        slog_scope::info!("Document {}: part of a split of document {}, split check skipped", id, document.original_file_name.as_deref().and_then(part_of).map_or(0, |p| p.0));
        return false;
    }
    if document.page_count > Some(MAX_PAGES) {
        slog_scope::info!("Document {}: more than {} pages, split check skipped", id, MAX_PAGES);
        return false;
    }
    if config.split == Action::On {
        // An earlier run split it but did not see the split finish: tag the original now instead of splitting it again.
        match original_file_names(client, base_url, &format!("{}_", id)).await {
            Ok(names) if names.iter().any(|n| part_of(n).is_some_and(|p| p.0 == id)) => {
                slog_scope::info!("Document {}: already split, marking the original tagged", id);
                tag_original(client, base_url, fields, id).await;
                return true;
            }
            Ok(_) => {}
            Err(e) => {
                slog_scope::warn!("Document {}: cannot check for an earlier split, skipped until the next run: {}", id, e);
                return true;
            }
        }
    }
    let Some(texts) = read_pages(client, base_url, document, "split check").await else { return false };
    let answer = match generate_response(llm, &model.to_string(), prompt(&texts)).await {
        Ok(answer) => answer,
        Err(e) => {
            slog_scope::error!("Document {}: split check failed, LLM error: {}", id, e);
            return false;
        }
    };
    let groups = match page_groups(&answer, texts.len()) {
        Ok(groups) => groups,
        Err(e) => {
            slog_scope::warn!("Document {}: invalid split answer from LLM, nothing changed: {}", id, e);
            slog_scope::debug!("Split answer was: {}", answer);
            return false;
        }
    };
    if groups.len() < 2 {
        slog_scope::debug!("Document {}: one topic, not split", id);
        return false;
    }
    let pages = ranges(&groups);
    if config.split == Action::DryRun {
        slog_scope::info!("Document {}: would split into pages {} (dry run)", id, pages);
        return false;
    }
    let answer = match split_document(client, base_url, id, &pages, config.delete_original).await {
        Ok(answer) => answer,
        Err(e) => {
            slog_scope::error!("Document {}: split into pages {} failed: {}", id, pages, e);
            return false;
        }
    };
    slog_scope::info!("Document {}: split requested into pages {} (delete original: {})", id, pages, config.delete_original);
    // The parts copy the original's custom fields when paperless's task runs: tagging the original before then would mark them tagged too.
    let status = match answer.get("task_id").and_then(Value::as_str) {
        Some(task) => wait_for_task(client, base_url, task, SPLIT_TASK_TIMEOUT).await,
        None if answer.is_object() => TaskStatus::Done, // paperless 2 splits within the request
        None => TaskStatus::Running,
    };
    match status {
        TaskStatus::Done => tag_original(client, base_url, fields, id).await,
        TaskStatus::Failed(e) => {
            slog_scope::error!("Document {}: paperless failed to split it into pages {}: {}", id, pages, e);
            return false;
        }
        TaskStatus::Running => slog_scope::warn!("Document {}: split not seen to finish within {}s; the original stays untagged and a later run tags it once its parts exist", id, SPLIT_TASK_TIMEOUT.as_secs()),
    }
    true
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
        let prompt = prompt(&texts);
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
        assert!(!is_split_part(&doc(1088, "1085_3-5.pdf", 2)), "page count must match the range");
        assert!(!is_split_part(&doc(40, "2024_05-17.pdf", 6)), "a date-named scan is no part");
        assert!(!is_split_part(&doc(40, "20240115_1-2.pdf", 2)), "the original must be older");
        assert!(!is_split_part(&doc(1088, "1085_5-3.pdf", 3)));
        assert!(!is_split_part(&doc(1088, "2026-12-18-07-51-15.pdf", 3)));
        assert!(!is_split_part(&doc(1088, "1085_3-5.png", 3)));
        assert_eq!(part_of("1085_+3-5.pdf"), None);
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
