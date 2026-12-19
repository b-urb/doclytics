use chrono::{Days, Local, NaiveDate};
use reqwest::Client;
use serde_json::Value;
use crate::paperless::{add_note, delete_note};
use crate::Document;

/// Start of the note doclytics leaves on a document it failed on. The note is the only place the retry date is kept.
const FAILED_NOTE: &str = "doclytics: failed ";
const RETRY_FROM: &str = "x, next try from ";
const MAX_WAIT_DAYS: u64 = 30;
const REASON_CHARS: usize = 300;

#[derive(Debug, PartialEq)]
pub struct Failure {
    note: u64,
    pub attempts: u32,
    pub retry_from: NaiveDate,
    pub reason: String,
}

/// Two days after the first failure, so the next night's run skips the document, then doubling.
fn wait_days(attempts: u32) -> u64 {
    2u64.saturating_pow(attempts).min(MAX_WAIT_DAYS)
}

fn note_text(attempts: u32, retry_from: NaiveDate, reason: &str) -> String {
    let reason: String = reason.chars().take(REASON_CHARS).collect();
    format!("{}{}{}{}: {}", FAILED_NOTE, attempts, RETRY_FROM, retry_from, reason)
}

fn parse(note: &Value) -> Option<Failure> {
    let (attempts, rest) = note.get("note")?.as_str()?.strip_prefix(FAILED_NOTE)?.split_once(RETRY_FROM)?;
    let (date, reason) = rest.split_once(": ")?;
    Some(Failure { note: note.get("id")?.as_u64()?, attempts: attempts.parse().ok()?, retry_from: date.parse().ok()?, reason: reason.to_string() })
}

fn failures(document: &Document) -> impl Iterator<Item = Failure> + '_ {
    document.notes.iter().filter_map(parse)
}

/// The document's latest failure while its retry date is still to come.
pub fn waiting(document: &Document) -> Option<Failure> {
    failures(document).max_by_key(|f| f.note).filter(|f| Local::now().date_naive() < f.retry_from)
}

pub async fn failed(client: &Client, base_url: &str, document: &Document, reason: &str) {
    let attempts = failures(document).max_by_key(|f| f.note).map_or(0, |f| f.attempts).saturating_add(1);
    let retry_from = Local::now().date_naive() + Days::new(wait_days(attempts));
    slog_scope::error!("Document {}: failed {}x, next try from {}: {}", document.id, attempts, retry_from, reason);
    match add_note(client, base_url, document.id, &note_text(attempts, retry_from, reason)).await {
        Ok(()) => clear(client, base_url, document).await,
        Err(e) => slog_scope::error!("Document {}: leaving the failure note failed, the next run tries it again: {}", document.id, e),
    }
}

/// Deletes the failure notes the document had when it was read.
pub async fn clear(client: &Client, base_url: &str, document: &Document) {
    for failure in failures(document) {
        if let Err(e) = delete_note(client, base_url, document.id, failure.note).await {
            slog_scope::warn!("Document {}: deleting its old failure note failed: {}", document.id, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_round_trips_and_other_notes_are_ignored() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let text = note_text(2, date, "LLM request failed with 400: {\"a\": 1}");
        assert_eq!(text, "doclytics: failed 2x, next try from 2026-12-21: LLM request failed with 400: {\"a\": 1}");
        let failure = parse(&serde_json::json!({"id": 5, "note": text})).unwrap();
        assert_eq!(failure, Failure { note: 5, attempts: 2, retry_from: date, reason: "LLM request failed with 400: {\"a\": 1}".into() });
        for other in ["doclytics: split into pages 1,2", "doclytics: failed to please", "call back", "doclytics: failed 2x, next try from soon: x"] {
            assert_eq!(parse(&serde_json::json!({"id": 5, "note": other})), None);
        }
    }

    #[test]
    fn waits_longer_each_time_and_never_just_one_night() {
        assert_eq!([1, 2, 3, 4, 5, 99].map(wait_days), [2, 4, 8, 16, 30, 30]);
    }
}
