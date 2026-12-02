use reqwest::Client;
use crate::paperless::{delete_pages, download_archive};
use crate::Document;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Removal {
    Off,
    DryRun,
    On,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub removal: Removal,
    pub threshold: usize,
}

impl Config {
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let removal = match var("DOCLYTICS_REMOVE_BLANK_PAGES").map(|v| v.trim().to_lowercase()).as_deref() {
            None | Some("false" | "0" | "no" | "") => Removal::Off,
            Some("true" | "1" | "yes") => Removal::On,
            Some("dry-run") => Removal::DryRun,
            Some(v) => return Err(format!("DOCLYTICS_REMOVE_BLANK_PAGES must be true, false or dry-run, got {:?}", v)),
        };
        let threshold = match var("DOCLYTICS_BLANK_PAGE_THRESHOLD").filter(|v| !v.trim().is_empty()) {
            None => 10,
            Some(v) => v.trim().parse().map_err(|_| format!("DOCLYTICS_BLANK_PAGE_THRESHOLD must be a whole number, got {:?}", v))?,
        };
        Ok(Config { removal, threshold })
    }
}

pub fn page_texts(pdf: &[u8]) -> Result<Vec<String>, lopdf::Error> {
    let doc = lopdf::Document::load_mem(pdf)?;
    doc.get_pages().keys().map(|&n| doc.extract_text(&[n])).collect()
}

fn is_blank(text: &str, threshold: usize) -> bool {
    non_whitespace(text) < threshold
}

pub fn blank_pages(texts: &[String], threshold: usize) -> Vec<u32> {
    let blank: Vec<u32> = texts.iter().enumerate()
        .filter(|(_, t)| is_blank(t, threshold))
        .map(|(i, _)| i as u32 + 1)
        .collect();
    if blank.len() == texts.len() { Vec::new() } else { blank }
}

fn non_whitespace(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

pub fn text_matches_content(texts: &[String], content: &str) -> bool {
    let extracted: usize = texts.iter().map(|t| non_whitespace(t)).sum();
    extracted * 10 >= non_whitespace(content) * 9
}

pub async fn remove_blank_pages(client: &Client, base_url: &str, document: &Document, config: Config) {
    if config.removal == Removal::Off {
        return;
    }
    let id = document.id;
    let is_pdf = document.original_file_name.as_deref().is_some_and(|n| n.to_lowercase().ends_with(".pdf"));
    if !is_pdf || document.archived_file_name.is_none() {
        slog_scope::debug!("Document {}: no archived PDF, blank page check skipped", id);
        return;
    }
    let texts = match download_archive(client, base_url, id).await.map_err(|e| e.to_string())
        .and_then(|pdf| page_texts(&pdf).map_err(|e| e.to_string())) {
        Ok(texts) => texts,
        Err(e) => {
            slog_scope::warn!("Document {}: blank page check skipped, cannot read archived PDF: {}", id, e);
            return;
        }
    };
    if document.page_count != Some(texts.len()) {
        slog_scope::warn!("Document {}: archived PDF has {} pages, paperless counts {:?}; still being reprocessed, blank page check skipped", id, texts.len(), document.page_count);
        return;
    }
    if !text_matches_content(&texts, &document.content) {
        slog_scope::warn!("Document {}: text read from the archived PDF does not match paperless's content, blank page check skipped", id);
        return;
    }
    let blank = blank_pages(&texts, config.threshold);
    if blank.is_empty() {
        if texts.len() > 1 && texts.iter().all(|t| is_blank(t, config.threshold)) {
            slog_scope::warn!("Document {}: all {} pages look blank, none removed", id, texts.len());
        }
        return;
    }
    if config.removal == Removal::DryRun {
        slog_scope::info!("Document {}: would remove blank pages {:?} of {} (dry run)", id, blank, texts.len());
        return;
    }
    match delete_pages(client, base_url, id, &blank).await {
        Ok(()) => slog_scope::info!("Document {}: removing blank pages {:?} of {}", id, blank, texts.len()),
        Err(e) => slog_scope::error!("Document {}: removing blank pages {:?} failed: {}", id, blank, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(pages: &[&str]) -> Vec<String> {
        pages.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn pages_under_threshold_are_blank() {
        assert_eq!(blank_pages(&texts(&["Invoice no. 4711", " \n\t ", ". ,", "Page three text"]), 10), vec![2, 3]);
        assert_eq!(blank_pages(&texts(&["Invoice no. 4711", "123456789", "1234567890"]), 10), vec![2]);
    }

    #[test]
    fn only_page_and_all_blank_documents_are_kept() {
        assert!(blank_pages(&texts(&[""]), 10).is_empty());
        assert!(blank_pages(&texts(&["", " ", "x"]), 10).is_empty());
        assert!(blank_pages(&texts(&[]), 10).is_empty());
    }

    #[test]
    fn extraction_that_lost_text_is_rejected() {
        assert!(text_matches_content(&texts(&["Invoice 4711", ""]), "Invoice 4711"));
        assert!(text_matches_content(&texts(&["", ""]), ""));
        assert!(!text_matches_content(&texts(&["Invoice 4711", ""]), "Invoice 4711\nTerms and conditions"));
    }

    #[test]
    fn config_parses_flag_and_threshold() {
        let config = |pairs: &[(&str, &str)]| {
            let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            Config::from_vars(move |k| pairs.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()))
        };
        assert_eq!(config(&[]).unwrap(), Config { removal: Removal::Off, threshold: 10 });
        assert_eq!(config(&[("DOCLYTICS_REMOVE_BLANK_PAGES", "TRUE"), ("DOCLYTICS_BLANK_PAGE_THRESHOLD", "25")]).unwrap(), Config { removal: Removal::On, threshold: 25 });
        assert_eq!(config(&[("DOCLYTICS_REMOVE_BLANK_PAGES", "dry-run")]).unwrap().removal, Removal::DryRun);
        assert!(config(&[("DOCLYTICS_REMOVE_BLANK_PAGES", "maybe")]).is_err());
        assert!(config(&[("DOCLYTICS_BLANK_PAGE_THRESHOLD", "-1")]).is_err());
    }
}
