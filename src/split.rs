use reqwest::Client;
use serde_json::Value;
use crate::blank_pages::read_pages;
use crate::config::{action, Action};
use crate::llm_api::{generate_response, LlmClient};
use crate::paperless::{add_note, auto_matched, edit_pdf, get_document, may_have_been_accepted, original_checksum, patch_document, retry, split_document, update_document_fields, wait_for_task, TaskStatus};
use crate::{extract_json_object, is_tagged, Document, Field, Mode};

const PAGE_HEAD_CHARS: usize = 1500;
const PAGE_TAIL_CHARS: usize = 700;
const FIELD_CHARS: usize = 40;
/// About 3200 tokens at 2.5 characters each, which leaves a 4096-token context room for the answer.
const GROUP_PROMPT_CHARS: usize = 8000;
/// Room for the instructions in the group prompt; the rest is shared between the page lines.
const GROUP_INSTRUCTION_CHARS: usize = 1400;
const PAGE_LINE_CHARS: usize = 240;
// ponytail: more pages leave each under about 110 characters of GROUP_PROMPT_CHARS; group in overlapping windows if longer scans matter.
const MAX_PAGES: usize = 60;
const LLM_RETRY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
const SPLIT_TASK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// Start of the note doclytics leaves on a document it splits. The parts do not inherit notes, so it marks the original only.
const SPLIT_NOTE: &str = "doclytics: split into pages ";

pub enum Outcome {
    /// Split, or its split still runs: no further processing now.
    Handled,
    /// Not split: process the document as read.
    Unchanged,
    /// Not split after LLM calls or a wait: process this fresh copy, which keeps changes made meanwhile.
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

fn clamp(text: &str, chars: usize) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(chars).collect()
}

/// Stage 1: asks for one page's fingerprint. Page numbers and closings sit at the bottom, so a long page keeps its end too.
pub fn page_prompt(text: &str) -> String {
    let text = text.trim();
    let count = text.chars().count();
    let excerpt = if count <= PAGE_HEAD_CHARS + PAGE_TAIL_CHARS {
        text.to_string()
    } else {
        let head: String = text.chars().take(PAGE_HEAD_CHARS).collect();
        let tail: String = text.chars().skip(count - PAGE_TAIL_CHARS).collect();
        format!("{}\n[...]\n{}", head, tail)
    };
    format!(
        "The following text was read from one page of a scan. Answer only with a JSON object with these keys, \
        each value copied from the page and short, \"\" if the page does not show it:\n\
        \"page\": the printed page number, with the total if shown, for example \"2/3\"\n\
        \"sender\": the person or organisation that wrote it\n\
        \"recipient\": the person or organisation it is addressed to\n\
        \"date\": the date of the letter or document\n\
        \"reference\": an invoice, customer, contract or file number\n\
        \"subject\": the subject line, title or topic\n\
        \"opening\": true if the page has a letterhead, title or salutation that starts a document, else false\n\
        \"closing\": true if the page has a closing formula or signature, else false\n\
        No other text.\n\n=== Page ===\n{}\n",
        excerpt
    )
}

fn line_chars(pages: usize) -> usize {
    ((GROUP_PROMPT_CHARS - GROUP_INSTRUCTION_CHARS) / pages.max(1)).saturating_sub(1).min(PAGE_LINE_CHARS)
}

/// What stage 2 sees of a page, and the page number printed on it.
#[derive(Debug, PartialEq)]
pub struct Fingerprint {
    line: String,
    printed: Option<Printed>,
    starts: bool,
}

/// The page number printed on a page, with the total if it shows one: `2/3`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Printed {
    page: u32,
    total: Option<u32>,
}

fn printed(text: &str) -> Option<Printed> {
    let mut numbers = text.split(|c: char| !c.is_ascii_digit()).filter_map(number);
    Some(Printed { page: numbers.next()?, total: numbers.next() })
}

/// Reads stage 1's answer. None when it is no JSON object.
pub fn fingerprint(answer: &str, text: &str, pages: usize) -> Option<Fingerprint> {
    let fields: serde_json::Map<String, Value> = serde_json::from_str(&extract_json_object(answer).ok()?).ok()?;
    let field_chars = (line_chars(pages) / 5).min(FIELD_CHARS);
    let value = |key: &str| match fields.get(key) {
        Some(Value::String(v)) => Some(clamp(v, field_chars)).filter(|v| !matches!(v.to_lowercase().as_str(), "" | "n/a" | "none" | "null" | "unknown")),
        Some(Value::Number(v)) => Some(v.to_string()),
        _ => None,
    };
    let flag = |key: &str| fields.get(key).is_some_and(|v| v == &Value::Bool(true) || v.as_str().is_some_and(|v| v.eq_ignore_ascii_case("true")));
    let page = value("page");
    let printed = page.as_deref().and_then(printed);
    let mut parts: Vec<String> = Vec::new();
    parts.extend(page.map(|v| format!("page {}", v)));
    parts.extend(flag("opening").then(|| "starts".to_string()));
    parts.extend(flag("closing").then(|| "ends".to_string()));
    for (key, label) in [("reference", "ref"), ("sender", "from"), ("subject", "about"), ("date", "dated"), ("recipient", "to")] {
        parts.extend(value(key).map(|v| format!("{} {}", label, v)));
    }
    if ["reference", "sender", "subject"].iter().all(|key| value(key).is_none()) {
        parts.push(page_text(text));
    }
    Some(Fingerprint { line: parts.join(" | "), printed, starts: flag("opening") })
}

fn page_text(text: &str) -> String {
    format!("text: {}", clamp(text, PAGE_LINE_CHARS))
}

// Each wording groups the other kind of scan worse (gemma4:12b-it-qat on real scans, 2026-12-19).
const PAGES_IN_ORDER: &str = "Only if printed page numbers, sender and reference show that the scan is out of order, \
    put pages that are apart into one document, in their reading order.";
const PAGES_APART: &str = "Pages that are apart are one document only if their printed page numbers \
    and sender show it: page 1/2 of a letter, then a page from someone else, then page 2/2 make two documents, not one. \
    List the pages of a document in the order of the scan.";

/// Whether a page printed 1/2 is followed by another document's page while its 2/2 is elsewhere.
/// A page without a total that starts nothing, such as a blank back, counts as part of the page before it.
fn out_of_order(fingerprints: &[Fingerprint]) -> bool {
    let continues = |a: &Fingerprint, b: &Fingerprint| match (a.printed, b.printed) {
        (Some(a), Some(b)) => a.total.is_some() && a.total == b.total && b.page == a.page + 1,
        _ => false,
    };
    let pages: Vec<&Fingerprint> = fingerprints.iter().filter(|f| f.starts || f.printed.is_some_and(|p| p.total.is_some())).collect();
    pages.iter().enumerate().any(|(i, page)| {
        pages.get(i + 1).is_none_or(|next| !continues(page, next))
            && pages.iter().enumerate().any(|(j, other)| continues(page, other) && (j == 0 || !continues(pages[j - 1], other)))
    })
}

/// Stage 2: asks for the groups. Its size depends on the number of pages only and stays within GROUP_PROMPT_CHARS.
pub fn group_prompt(fingerprints: &[Fingerprint]) -> String {
    let pages = fingerprints.len();
    let mut prompt = format!(
        "One scanned PDF has {} pages. It may hold several separate documents (letters, invoices, contracts, ...) that were scanned together. \
        Below is one line per page: its number in the scan, then what the page shows (printed page number, whether it starts or ends a document, \
        sender, reference, subject, date, recipient). Decide which pages belong to which document. \
        A cover letter belongs with the pages it encloses or refers to (an invoice, a certificate, terms), \
        and an attachment stays with the letter it belongs to. A page that shows little, or a blank page, belongs with the page before it. \
        The pages of a document normally follow each other. {} \
        Answer only with a JSON array of arrays of scan page numbers, one inner array per document, \
        covering every page exactly once, for example [[1,2],[3]]. If all pages belong to one document, answer [[1,...,{}]]. \
        No other text.\n\n",
        pages, if out_of_order(fingerprints) { PAGES_APART } else { PAGES_IN_ORDER }, pages
    );
    for (i, fingerprint) in fingerprints.iter().enumerate() {
        prompt.push_str(&clamp(&format!("{}: {}", i + 1, fingerprint.line), line_chars(pages)));
        prompt.push('\n');
    }
    prompt
}

/// The page groups in the LLM's answer, ordered by their first page in the scan. Pages within a group keep the answer's order.
pub fn page_groups(answer: &str, page_count: usize) -> Result<Vec<Vec<u32>>, String> {
    let json = extract_json_object(answer)?;
    let mut groups: Vec<Vec<u32>> = serde_json::from_str(&json).map_err(|e| format!("not an array of page number arrays: {}", e))?;
    let mut pages: Vec<u32> = groups.iter().flatten().copied().collect();
    pages.sort_unstable();
    if groups.iter().any(|g| g.is_empty()) || pages != (1..=page_count as u32).collect::<Vec<_>>() {
        return Err(format!("groups {:?} do not cover pages 1-{} once each", groups, page_count));
    }
    groups.sort_by_key(|g| g.iter().min().copied());
    Ok(groups)
}

fn number(s: &str) -> Option<u32> {
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None }
}

/// Paperless names the parts of a `split` `<original id>_<first>-<last>.pdf`.
pub fn part_of(original_file_name: &str) -> Option<(u32, u32, u32)> {
    let (id, range) = original_file_name.strip_suffix(".pdf")?.split_once('_')?;
    let (first, last) = range.split_once('-')?;
    Some((number(id)?, number(first)?, number(last)?))
}

/// Paperless names the parts of an `edit_pdf` `<original id>_edit_<n>.pdf`.
pub fn edited_part_of(original_file_name: &str) -> Option<u32> {
    let (id, n) = original_file_name.strip_suffix(".pdf")?.split_once("_edit_")?;
    number(n).and(number(id))
}

/// The original of a part made by `split`: the part is named like one, its original is older, and it has no more pages than the range (blank page removal may drop some).
pub fn split_original(document: &Document) -> Option<u32> {
    let (original, first, last) = part_of(document.original_file_name.as_deref()?)?;
    (original < document.id && first <= last && document.page_count.map_or(true, |n| n as u32 <= last - first + 1)).then_some(original)
}

/// The original of a part doclytics made with `edit_pdf`. A PDF edited by hand is named alike, but its original has no split note.
/// Fails when paperless does not answer, so that the document waits for a later run.
async fn edited_original(client: &Client, base_url: &str, document: &Document) -> Result<Option<u32>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(original) = document.original_file_name.as_deref().and_then(edited_part_of).filter(|original| *original < document.id) else { return Ok(None) };
    match retry(|| get_document(client, base_url, original)).await {
        Ok(read) => Ok(split_note(&read).map(|_| original)),
        Err(e) if matches!(http_status(&e), Some(reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::FORBIDDEN)) => Ok(Some(original)),
        Err(e) => Err(e),
    }
}

fn http_status(e: &Box<dyn std::error::Error + Send + Sync>) -> Option<reqwest::StatusCode> {
    e.downcast_ref::<reqwest::Error>().and_then(reqwest::Error::status)
}

/// Marks the original tagged from a fresh read, so changes made while waiting for the split are kept.
async fn tag_original(client: &Client, base_url: &str, fields: &Vec<Field>, id: u32, delete_original: bool) {
    let fresh = match get_document(client, base_url, id).await {
        Ok(fresh) => fresh,
        Err(e) if delete_original && http_status(&e) == Some(reqwest::StatusCode::NOT_FOUND) => return,
        Err(e) => {
            slog_scope::error!("Document {}: split, but reading it to mark it tagged failed; a later run processes it without splitting: {}", id, e);
            return;
        }
    };
    if let Err(e) = update_document_fields(client, &fresh, fields, &Default::default(), base_url, Mode::NoCreate).await {
        slog_scope::error!("Document {}: split, but marking it tagged failed; a later run processes it without splitting: {}", id, e);
    }
}

/// What paperless matched from a document's text: for a mixed scan it describes one part at most.
#[derive(Debug, Default, PartialEq)]
struct Matched {
    document_type: Option<u32>,
    correspondent: Option<u32>,
    storage_path: Option<u32>,
    tags: Vec<u32>,
}

impl Matched {
    async fn read(client: &Client, base_url: &str, document: &Document) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let one = |endpoint: &'static str, id: Option<u32>| async move {
            retry(|| auto_matched(client, base_url, endpoint, id.as_slice())).await.map(|ids| ids.first().copied())
        };
        Ok(Matched {
            document_type: one("document_types", document.document_type).await?,
            correspondent: one("correspondents", document.correspondent).await?,
            storage_path: one("storage_paths", document.storage_path).await?,
            tags: retry(|| auto_matched(client, base_url, "tags", &document.tags)).await?,
        })
    }

    /// Takes the values off the original. Paperless matches a new document before its workflows run, but only where it carries no value yet:
    /// parts that inherit none get their own.
    async fn clear(&self, client: &Client, base_url: &str, id: u32) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if *self == Matched::default() {
            return Ok(());
        }
        slog_scope::info!("Document {}: clearing what paperless matched on the whole scan, so that its parts do not inherit it: {:?}", id, self);
        self.patch(client, base_url, id, |fresh, value| (fresh == value).then_some(None), |tags| tags.retain(|t| !self.tags.contains(t))).await
    }

    /// Puts the values back on an original that was not split after all.
    async fn restore(&self, client: &Client, base_url: &str, id: u32) {
        if *self == Matched::default() {
            return;
        }
        let restored = self.patch(client, base_url, id, |fresh, value| fresh.is_none().then_some(value), |tags| {
            let missing: Vec<u32> = self.tags.iter().copied().filter(|t| !tags.contains(t)).collect();
            tags.extend(missing);
        }).await;
        if let Err(e) = restored {
            slog_scope::error!("Document {}: not split, and putting back {:?} failed: {}", id, self, e);
        }
    }

    /// Changes the matched values on a fresh read, so changes made meanwhile are kept. `single` gets the document's value and the matched one, and gives the new one.
    async fn patch(&self, client: &Client, base_url: &str, id: u32, single: impl Fn(Option<u32>, Option<u32>) -> Option<Option<u32>>, change_tags: impl Fn(&mut Vec<u32>)) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let fresh = retry(|| get_document(client, base_url, id)).await?;
        let mut body = serde_json::Map::new();
        for (key, on_document, matched) in [
            ("document_type", fresh.document_type, self.document_type),
            ("correspondent", fresh.correspondent, self.correspondent),
            ("storage_path", fresh.storage_path, self.storage_path),
        ] {
            if let Some(value) = matched.and_then(|_| single(on_document, matched)) {
                body.insert(key.to_string(), serde_json::json!(value));
            }
        }
        let mut tags = fresh.tags.clone();
        change_tags(&mut tags);
        if tags != fresh.tags {
            body.insert("tags".to_string(), serde_json::json!(tags));
        }
        if body.is_empty() {
            return Ok(());
        }
        let body = Value::Object(body);
        retry(|| patch_document(client, base_url, id, &body)).await
    }
}

/// Whether every group is a run of consecutive pages, which is all paperless's `split` takes.
fn consecutive(groups: &[Vec<u32>]) -> bool {
    groups.iter().all(|g| g.windows(2).all(|w| w[1] == w[0] + 1))
}

/// Groups as `1-2,3`, paperless's notation for `split`. A group with gaps or reordered pages reads `1-2+5`.
pub fn ranges(groups: &[Vec<u32>]) -> String {
    groups.iter().map(|g| {
        g.chunk_by(|a, b| *b == a + 1).map(|run| match run {
            [single] => single.to_string(),
            _ => format!("{}-{}", run[0], run[run.len() - 1]),
        }).collect::<Vec<_>>().join("+")
    }).collect::<Vec<_>>().join(",")
}

/// Puts the pages of a group in their printed order, which the LLM often leaves as scanned: `3/5, 5/5, 4/5` becomes `3/5, 4/5, 5/5`.
/// Only neighbours of one total whose numbers have no gap and no repeat are moved, each with the unnumbered pages behind it.
fn sort_by_printed(groups: &mut [Vec<u32>], fingerprints: &[Fingerprint]) {
    let printed = |page: u32| fingerprints.get(page as usize - 1).and_then(|f| f.printed).filter(|p| p.total.is_some());
    for group in groups {
        let mut blocks: Vec<&[u32]> = group.chunk_by(|_, &page| printed(page).is_none()).collect();
        for run in blocks.chunk_by_mut(|a, b| printed(a[0]).map(|p| p.total) == printed(b[0]).map(|p| p.total)) {
            let mut sorted = run.to_vec();
            sorted.sort_by_key(|block| printed(block[0]).map(|p| p.page));
            if sorted.windows(2).all(|w| printed(w[1][0]).map(|p| p.page) == printed(w[0][0]).map(|p| p.page + 1)) {
                run.copy_from_slice(&sorted);
            }
        }
        let sorted = blocks.concat();
        if order_is_printed(std::slice::from_ref(&sorted), fingerprints) {
            *group = sorted;
        }
    }
}

/// Whether printed page numbers confirm every place where a group skips or turns back:
/// the page there carries the number after the group's last printed one, and no other total than this numbering showed so far.
fn order_is_printed(groups: &[Vec<u32>], fingerprints: &[Fingerprint]) -> bool {
    let printed = |page: u32| fingerprints.get(page as usize - 1).and_then(|f| f.printed);
    groups.iter().all(|group| (1..group.len()).filter(|&i| group[i] != group[i - 1] + 1).all(|i| {
        let before = group[..i].iter().rev().find_map(|&page| printed(page));
        // A printed 1 starts a new numbering, such as an invoice behind its cover letter.
        let mut total = None;
        for earlier in group[..i].iter().rev().filter_map(|&page| printed(page)) {
            total = total.or(earlier.total);
            if earlier.page == 1 {
                break;
            }
        }
        matches!((before, printed(group[i])), (Some(a), Some(b)) if b.page == a.page + 1 && (total == b.total || total.is_none() || b.total.is_none()))
    }))
}

/// Stage 1 for all pages. A page that fails is asked for once more. Fails when more than one page in ten gives no fingerprint: the groups would be guesses.
async fn fingerprints(llm: &LlmClient, model: &str, id: u32, texts: &[String]) -> Result<Vec<Fingerprint>, String> {
    let mut found = Vec::new();
    let mut failed = 0;
    for (i, text) in texts.iter().enumerate() {
        if !text.chars().any(char::is_alphanumeric) {
            found.push(Fingerprint { line: "blank page".to_string(), printed: None, starts: false });
            continue;
        }
        let mut answer = Err(String::new());
        for attempt in 0..2 {
            if attempt > 0 {
                tokio::time::sleep(LLM_RETRY_WAIT).await;
            }
            answer = generate_response(llm, &model.to_string(), page_prompt(text)).await.map_err(|e| e.to_string())
                .and_then(|answer| fingerprint(&answer, text, texts.len()).ok_or_else(|| "the answer is no JSON object".to_string()));
            if answer.is_ok() {
                break;
            }
        }
        found.push(match answer {
            Ok(fingerprint) => fingerprint,
            Err(e) => {
                failed += 1;
                if failed * 10 > texts.len() {
                    return Err(format!("no fingerprint of {} pages, last of page {}: {}", failed, i + 1, e));
                }
                slog_scope::warn!("Document {}: no fingerprint of page {}, using its first words: {}", id, i + 1, e);
                Fingerprint { line: page_text(text), printed: None, starts: false }
            }
        });
    }
    Ok(found)
}

/// The page groups the LLM finds, None when it fails or answers nonsense.
async fn find_groups(llm: &LlmClient, model: &str, id: u32, texts: &[String]) -> Option<Vec<Vec<u32>>> {
    let fingerprints = match fingerprints(llm, model, id, texts).await {
        Ok(fingerprints) => fingerprints,
        Err(e) => {
            slog_scope::error!("Document {}: split check failed, LLM error: {}", id, e);
            return None;
        }
    };
    let prompt = group_prompt(&fingerprints);
    slog_scope::debug!("Document {}: split prompt: {}", id, prompt);
    // The answer differs from call to call: an invalid one is asked for once more.
    for attempt in 0..2 {
        let answer = match generate_response(llm, &model.to_string(), prompt.clone()).await {
            Ok(answer) => answer,
            Err(e) => {
                slog_scope::error!("Document {}: split check failed, LLM error: {}", id, e);
                return None;
            }
        };
        let groups = page_groups(&answer, texts.len()).and_then(|mut groups| {
            sort_by_printed(&mut groups, &fingerprints);
            if order_is_printed(&groups, &fingerprints) { Ok(groups) } else { Err(format!("groups {} reorder pages without printed page numbers that show it", ranges(&groups))) }
        });
        match groups {
            Ok(groups) => return Some(groups),
            Err(e) if attempt == 0 => slog_scope::info!("Document {}: invalid split answer from LLM, asking again: {}", id, e),
            Err(e) => slog_scope::warn!("Document {}: invalid split answer from LLM, nothing changed: {}", id, e),
        }
        slog_scope::debug!("Split answer was: {}", answer);
    }
    None
}

pub async fn split_if_multiple(client: &Client, base_url: &str, llm: &LlmClient, model: &str, fields: &Vec<Field>, document: &Document, config: Config) -> Outcome {
    if config.split == Action::Off || document.page_count.unwrap_or(0) < 2 {
        return Outcome::Unchanged;
    }
    let id = document.id;
    let original = match split_original(document) {
        Some(original) => Some(original),
        None => match edited_original(client, base_url, document).await {
            Ok(original) => original,
            Err(e) => {
                slog_scope::error!("Document {}: cannot read the document it was made from, left for a later run: {}", id, e);
                return Outcome::Handled;
            }
        },
    };
    if let Some(original) = original {
        slog_scope::info!("Document {}: part of a split of document {}, split check skipped", id, original);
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
    let checksum = match retry(|| original_checksum(client, base_url, id)).await {
        Ok(checksum) => checksum,
        Err(e) => {
            slog_scope::error!("Document {}: cannot read its checksum before the split check, left for a later run: {}", id, e);
            return Outcome::Handled;
        }
    };
    let Some(texts) = read_pages(client, base_url, document, "split check").await else { return Outcome::Unchanged };
    let groups = find_groups(llm, model, id, &texts).await;
    // The calls above can take minutes: go on with a fresh copy, so changes made meanwhile are kept.
    let fresh = match retry(|| get_document(client, base_url, id)).await {
        Ok(fresh) => fresh,
        Err(e) => {
            slog_scope::error!("Document {}: reading it again after the split check failed, left for a later run: {}", id, e);
            return Outcome::Handled;
        }
    };
    if is_tagged(&fresh, fields) {
        return Outcome::Reread(fresh);
    }
    let Some(groups) = groups.filter(|groups| groups.len() > 1) else {
        slog_scope::debug!("Document {}: not split", id);
        return Outcome::Reread(fresh);
    };
    let pages = ranges(&groups);
    if config.split == Action::DryRun {
        slog_scope::info!("Document {}: would split into pages {} (dry run)", id, pages);
        return Outcome::Reread(fresh);
    }
    // Paperless may replace the file before it has read the new text.
    let same_file = match retry(|| original_checksum(client, base_url, id)).await {
        Ok(fresh) => fresh == checksum,
        Err(e) => {
            slog_scope::error!("Document {}: cannot read its checksum after the split check, not split into pages {}; left for a later run: {}", id, pages, e);
            return Outcome::Handled;
        }
    };
    if !same_file || fresh.content != document.content || fresh.page_count != document.page_count || split_note(&fresh) != split_note(document) {
        slog_scope::warn!("Document {}: its file or text changed during the split check, not split into pages {}; left for a later run", id, pages);
        return Outcome::Handled;
    }
    let matched = match Matched::read(client, base_url, &fresh).await {
        Ok(matched) => matched,
        Err(e) => {
            slog_scope::error!("Document {}: cannot read what paperless matched on it, not split into pages {}; left for a later run: {}", id, pages, e);
            return Outcome::Handled;
        }
    };
    if let Err(e) = matched.clear(client, base_url, id).await {
        slog_scope::error!("Document {}: clearing what paperless matched on it failed, not split into pages {}; left for a later run: {}", id, pages, e);
        matched.restore(client, base_url, id).await;
        return Outcome::Handled;
    }
    let result = if consecutive(&groups) {
        split_document(client, base_url, id, &pages, config.delete_original).await
    } else {
        edit_pdf(client, base_url, id, &groups, config.delete_original).await
    };
    let answer = match result {
        Ok(answer) => answer,
        Err(e) => {
            slog_scope::error!("Document {}: split into pages {} failed: {}", id, pages, e);
            if may_have_been_accepted(&e) {
                slog_scope::error!("Document {}: paperless may still split it, so {:?} stays cleared and it is not split again", id, matched);
                if let Err(e) = add_note(client, base_url, id, &format!("{}{}", SPLIT_NOTE, pages)).await {
                    slog_scope::error!("Document {}: leaving its split note failed; a later run may split it again: {}", id, e);
                }
                return Outcome::Handled;
            }
            matched.restore(client, base_url, id).await;
            return Outcome::Reread(fresh);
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
        slog_scope::error!("Document {}: split requested, but leaving its note failed; a later run may split it or check its parts again: {}", id, e);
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
            matched.restore(client, base_url, id).await;
            match get_document(client, base_url, id).await {
                Ok(fresh) => Outcome::Reread(fresh),
                Err(_) => Outcome::Handled,
            }
        }
        TaskStatus::Running | TaskStatus::Unknown => {
            slog_scope::warn!("Document {}: split not seen to finish within {}s; the original stays untagged until a later run processes it, and {:?} stays cleared", id, SPLIT_TASK_TIMEOUT.as_secs(), matched);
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
        assert!(page_prompt(&texts[2]).contains("=== Page ===\nDr. Weber"));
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
        assert!(split_original(&doc(1088, "1085_3-5.pdf", 3)).is_some());
        assert!(split_original(&doc(1086, "1085_1-1.pdf", 1)).is_some());
        assert!(split_original(&doc(1088, "1085_3-5.pdf", 2)).is_some(), "a blank page removed from the part");
        assert!(split_original(&doc(1088, "1085_3-5.pdf", 4)).is_none(), "more pages than the range");
        assert!(split_original(&doc(40, "2024_05-17.pdf", 6)).is_none(), "a date-named scan is no part");
        assert!(split_original(&doc(40, "20240115_1-2.pdf", 2)).is_none(), "the original must be older");
        assert!(split_original(&doc(1088, "1085_5-3.pdf", 3)).is_none());
        assert!(split_original(&doc(1088, "2026-12-18-07-51-15.pdf", 3)).is_none());
        assert!(split_original(&doc(1088, "1085_3-5.png", 3)).is_none());
        assert_eq!(part_of("1085_+3-5.pdf"), None);
        assert_eq!(edited_part_of("1085_edit_2.pdf"), Some(1085));
        assert_eq!(edited_part_of("1085_edited.pdf"), None);
        assert_eq!(edited_part_of("my_edit_2.pdf"), None);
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
        for answer in ["[[1],[3]]", "[[1,3],[2,3]]", "[[1,2],[2,3]]", "[[1,2,3,4]]", "[[0,1,2]]", "[[1,2],[]]", "[1,2,3]", "{\"pages\": 1}", "[[\"1\"]]", "no idea", "[[-1,2,3]]"] {
            assert!(page_groups(answer, 3).is_err(), "{} was accepted", answer);
        }
        assert_eq!(page_groups("[[1,2,3]]", 3).unwrap().len(), 1);
        assert_eq!(ranges(&page_groups("[[1],[2],[3]]", 3).unwrap()), "1,2,3");
    }

    #[test]
    fn groups_may_have_gaps_and_reordered_pages() {
        let groups = page_groups("[[3],[5,1,2],[4]]", 5).unwrap();
        assert_eq!(groups, vec![vec![5, 1, 2], vec![3], vec![4]]);
        assert_eq!(ranges(&groups), "5+1-2,3,4");
        assert!(!consecutive(&groups));
        assert!(!consecutive(&[vec![1, 3], vec![2]]));
        assert!(consecutive(&page_groups("[[3],[1,2]]", 3).unwrap()));
    }

    #[test]
    fn reordered_pages_need_printed_page_numbers() {
        let scan = |pages: &[&str]| pages.iter().map(|page| Fingerprint { line: String::new(), printed: printed(page), starts: false }).collect::<Vec<_>>();
        let groups = vec![vec![1, 3], vec![2]];
        assert!(order_is_printed(&groups, &scan(&["1/2", "1", "Page 2 of 2"])));
        assert!(order_is_printed(&groups, &scan(&["1", "1/1", "2/2"])));
        assert!(!order_is_printed(&groups, &scan(&["2", "1", "1"])));
        assert!(!order_is_printed(&groups, &scan(&["1", "", ""])));
        assert!(!order_is_printed(&groups, &scan(&["1/2", "1/3", "2/3"])), "another document's total");
        assert!(!order_is_printed(&groups, &scan(&["1/4", "1", "3/4"])), "a page is missing between");
        assert!(!order_is_printed(&[vec![1, 2, 5], vec![3, 4]], &scan(&["1/3", "2", "", "", "3/5"])), "a total shown earlier counts");
        assert!(order_is_printed(&[vec![1, 2, 4], vec![3]], &scan(&["1/1", "1", "", "2/2"])), "an enclosure has its own total");
        assert!(order_is_printed(&[vec![1, 2, 5, 6], vec![3, 4]], &scan(&["1/2", "", "1/1", "", "2/2", ""])), "blank backs");
        assert!(order_is_printed(&[vec![1, 2], vec![3]], &scan(&["", "", ""])));
    }

    #[test]
    fn fingerprint_keeps_what_the_page_shows() {
        let answer = r#"{"page": "2/3", "sender": "Stadtwerke\nMusterstadt", "recipient": "", "date": null, "reference": "4711]", "subject": "n/a", "opening": "true", "closing": false}"#;
        assert_eq!(fingerprint(answer, "x", 2), Some(Fingerprint { line: "page 2/3 | starts | ref 4711] | from Stadtwerke Musterstadt".to_string(), printed: Some(Printed { page: 2, total: Some(3) }), starts: true }));
        assert_eq!(fingerprint(r#"{"closing": true}"#, "Dear \n Ms Example", 2).unwrap().line, "ends | text: Dear Ms Example");
        assert_eq!(fingerprint("no idea", "x", 2), None);
        assert_eq!(fingerprint("[1]", "x", 2), None);
    }

    #[test]
    fn prompts_fit_a_4096_token_context() {
        assert!(page_prompt(&"ä".repeat(50_000)).chars().count() < 4000);
        let long = "x".repeat(500);
        let answer = serde_json::json!({"page": "1/2", "sender": long, "reference": "R".repeat(20), "subject": long, "date": long, "recipient": long, "opening": true, "closing": true}).to_string();
        for pages in [2, 14, 40, MAX_PAGES] {
            let prompt = group_prompt(&(0..pages).map(|_| fingerprint(&answer, "", pages).unwrap()).collect::<Vec<_>>());
            assert!(prompt.chars().count() <= GROUP_PROMPT_CHARS, "{} pages: {}", pages, prompt.chars().count());
            let last = prompt.lines().last().unwrap();
            assert!(last.starts_with(&format!("{}: page 1/2 | starts | ends | ref {} | from xx", pages, "R".repeat(20))) && last.contains("about xx"), "{}", last);
        }
    }

    /// Letter and page number of every page of a scan, in scan order.
    type Scan = Vec<(usize, usize)>;

    fn letter_pages(lengths: &[usize]) -> Scan {
        lengths.iter().enumerate().flat_map(|(letter, &n)| (1..=n).map(move |page| (letter, page))).collect()
    }

    /// Runs the whole split check against a stub paperless and a stub LLM that only knows what the prompts show.
    /// `read_again` overrides fields of the document when read again after the LLM calls, and its `checksum`; `failing` makes the LLM fail on every page.
    /// Returns the outcome, the bodies of the `bulk_edit` requests and the length of the longest prompt.
    async fn split_scan(scan: &Scan, read_again: Value, failing: bool) -> (Outcome, Vec<Value>, usize) {
        let (outcome, writes, longest) = split_scan_writes(scan, read_again, failing, 200).await;
        (outcome, writes.into_iter().filter(|w| w.get("method").is_some()).collect(), longest)
    }

    /// As `split_scan`, but returns the bodies of the document PATCHes too, in order. Paperless answers `bulk_edit` with `split_status`.
    async fn split_scan_writes(scan: &Scan, read_again: Value, failing: bool, split_status: u16) -> (Outcome, Vec<Value>, usize) {
        use axum::http::{Method, StatusCode, Uri};
        use std::sync::{Arc, Mutex};
        let length = |letter: usize| scan.iter().filter(|p| p.0 == letter).count();
        let filler = "Lorem ipsum dolor sit amet, consetetur sadipscing elitr.\n".repeat(60);
        let texts: Vec<String> = scan.iter().map(|&(letter, page)| {
            format!("Sender {} Ltd\nReference R-{}\n{}Page {} of {}", letter, letter, filler, page, length(letter))
        }).collect();
        let scan_pdf = pdf(&texts.iter().map(String::as_str).collect::<Vec<_>>());
        let document = serde_json::json!({
            "id": 1, "correspondent": null, "document_type": null, "storage_path": null, "title": "t", "content": "",
            "created": "", "created_date": null, "modified": "", "added": "", "archive_serial_number": null,
            "original_file_name": "scan.pdf", "archived_file_name": "scan.pdf", "owner": null, "notes": [], "tags": [],
            "custom_fields": [], "page_count": scan.len(), "user_can_change": true
        });
        let edits: Arc<Mutex<Vec<Value>>> = Default::default();
        let checksums = Arc::new(Mutex::new(vec![read_again["checksum"].as_str().unwrap_or("a").to_string(), "a".to_string()]));
        let longest: Arc<Mutex<usize>> = Default::default();
        let patched: Arc<Mutex<serde_json::Map<String, Value>>> = Default::default();
        let (edit_log, prompt_log, answer_document) = (edits.clone(), longest.clone(), {
            let mut document = document.clone();
            document.as_object_mut().unwrap().extend(read_again.as_object().unwrap().clone());
            document.to_string()
        });
        let app = axum::Router::new().fallback(move |method: Method, uri: Uri, body: axum::body::Bytes| {
            let (edit_log, prompt_log) = (edit_log.clone(), prompt_log.clone());
            let (checksums, patched) = (checksums.clone(), patched.clone());
            let (document, scan_pdf) = (answer_document.clone(), scan_pdf.clone());
            async move {
                let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                let answer = match (method.as_str(), uri.path()) {
                    ("GET", "/api/documents/1/download/") => scan_pdf,
                    ("GET", "/api/documents/1/metadata/") => serde_json::json!({"original_checksum": checksums.lock().unwrap().pop()}).to_string().into_bytes(),
                    ("PATCH", "/api/documents/1/") => {
                        patched.lock().unwrap().extend(body.as_object().unwrap().clone());
                        edit_log.lock().unwrap().push(body);
                        b"{}".to_vec()
                    }
                    ("GET", "/api/document_types/" | "/api/correspondents/" | "/api/tags/" | "/api/storage_paths/") => {
                        br#"{"results": [{"id": 5, "matching_algorithm": 4, "match": "Receipt"}, {"id": 6, "matching_algorithm": 6, "match": ""}, {"id": 7, "matching_algorithm": 0, "match": ""}]}"#.to_vec()
                    }
                    ("POST", "/api/documents/1/notes/") => {
                        edit_log.lock().unwrap().push(body);
                        b"[]".to_vec()
                    }
                    ("POST", "/api/documents/bulk_edit/") => {
                        edit_log.lock().unwrap().push(body);
                        if split_status != 200 {
                            return (StatusCode::from_u16(split_status).unwrap(), Vec::new());
                        }
                        br#"{"result": "OK"}"#.to_vec()
                    }
                    ("POST", "/v1/chat/completions") if failing => return (StatusCode::TOO_MANY_REQUESTS, Vec::new()),
                    ("POST", "/v1/chat/completions") => {
                        let prompt = body.pointer("/messages/0/content").and_then(Value::as_str).unwrap();
                        let mut longest = prompt_log.lock().unwrap();
                        *longest = prompt.chars().count().max(*longest);
                        serde_json::json!({"choices": [{"message": {"content": stub_llm(prompt)}}]}).to_string().into_bytes()
                    }
                    _ => {
                        let mut document: Value = serde_json::from_str(&document).unwrap();
                        document.as_object_mut().unwrap().extend(patched.lock().unwrap().clone());
                        document.to_string().into_bytes()
                    }
                };
                (StatusCode::OK, answer)
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let llm_config = crate::llm_api::LlmConfig::from_vars(|k| (k == "LLM_BASE_URL").then(|| format!("{}/v1", base_url))).unwrap();
        let config = Config { split: Action::On, delete_original: false };
        let outcome = split_if_multiple(&Client::new(), &base_url, &LlmClient::new(&llm_config), "m", &vec![Field { id: 3, name: "tagged".into(), data_type: "boolean".into() }], &serde_json::from_value(document).unwrap(), config).await;
        let edits = edits.lock().unwrap().clone();
        let longest = *longest.lock().unwrap();
        (outcome, edits, longest)
    }

    fn stub_llm(prompt: &str) -> String {
        let after = |text: &str, start: &str| text.split_once(start).map(|(_, rest)| rest.split(['\n', '|']).next().unwrap_or_default().trim().to_string());
        if let Some((_, page)) = prompt.split_once("=== Page ===\n") {
            return serde_json::json!({
                "page": after(page, "Page ").map(|p| p.replace(" of ", "/")), "sender": page.lines().next(),
                "reference": after(page, "Reference "), "recipient": "", "date": "", "subject": ""
            }).to_string();
        }
        let mut groups: std::collections::BTreeMap<String, Vec<(u32, u32)>> = Default::default();
        for line in prompt.lines() {
            let Some((scan_page, shown)) = line.split_once(": ").and_then(|(n, shown)| Some((number(n)?, shown))) else { continue };
            let printed = after(shown, "page ").and_then(|p| number(p.split('/').next()?)).unwrap_or(0);
            groups.entry(after(shown, "ref ").unwrap_or_default()).or_default().push((printed, scan_page));
        }
        let groups: Vec<Vec<u32>> = groups.into_values().map(|mut pages| {
            pages.sort_unstable();
            pages.into_iter().map(|p| p.1).collect()
        }).collect();
        serde_json::to_string(&groups).unwrap()
    }

    #[tokio::test]
    async fn mixed_14_page_scan_is_split_by_letter() {
        let mut scan = letter_pages(&[1, 1, 3, 2, 4, 3]);
        scan.swap(3, 6);
        let (outcome, edits, longest) = split_scan(&scan, serde_json::json!({}), false).await;
        assert!(matches!(outcome, Outcome::Handled) && edits.len() == 1 && longest <= GROUP_PROMPT_CHARS);
        let body = &edits[0];
        assert_eq!(body["method"], "edit_pdf");
        let operations: Vec<(u64, u64)> = body["parameters"]["operations"].as_array().unwrap().iter()
            .map(|op| (op["doc"].as_u64().unwrap(), op["page"].as_u64().unwrap())).collect();
        assert_eq!(operations, [(0, 1), (1, 2), (2, 3), (2, 7), (2, 5), (3, 6), (3, 4), (4, 8), (4, 9), (4, 10), (4, 11), (5, 12), (5, 13), (5, 14)]);
        assert_eq!(body["parameters"]["delete_original"], false);
    }

    #[tokio::test]
    async fn long_40_page_scan_is_split_by_letter() {
        let (outcome, edits, longest) = split_scan(&letter_pages(&[2, 1, 5, 10, 3, 1, 8, 6, 4]), serde_json::json!({}), false).await;
        assert!(matches!(outcome, Outcome::Handled) && edits.len() == 1 && longest <= GROUP_PROMPT_CHARS);
        let body = &edits[0];
        assert_eq!(body["method"], "split");
        assert_eq!(body["parameters"]["pages"], "1-2,3,4-8,9-18,19-21,22,23-30,31-36,37-40");
    }

    #[tokio::test]
    async fn parts_do_not_inherit_what_paperless_matched_on_the_scan() {
        let scan = letter_pages(&[2, 1]);
        let typed = serde_json::json!({"document_type": 5, "correspondent": 7, "tags": [6, 7]});
        let (_, writes, _) = split_scan_writes(&scan, typed.clone(), false, 200).await;
        assert_eq!(writes[0], serde_json::json!({"document_type": null, "tags": [7]}), "cleared before the split, values set by hand kept");
        assert_eq!(writes[1]["method"], "split");
        assert_eq!(writes.len(), 4);
        assert_eq!(writes[3].as_object().unwrap().keys().collect::<Vec<_>>(), ["custom_fields"], "only marked tagged after the split");

        let (outcome, writes, _) = split_scan_writes(&scan, typed.clone(), false, 403).await;
        assert!(matches!(outcome, Outcome::Reread(_)));
        assert_eq!(writes[2..], [serde_json::json!({"document_type": 5, "tags": [7, 6]})], "put back when paperless refuses the split");

        let (outcome, writes, _) = split_scan_writes(&scan, typed, false, 504).await;
        assert!(matches!(outcome, Outcome::Handled));
        assert_eq!(writes[2..], [serde_json::json!({"note": "doclytics: split into pages 1-2,3"})], "stays cleared, and the note keeps a later run from splitting it twice");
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

    #[tokio::test]
    async fn changed_document_or_failing_llm_is_not_split() {
        let scan = letter_pages(&[2, 1]);
        for change in [serde_json::json!({"content": "later"}), serde_json::json!({"checksum": "b"})] {
            let (outcome, edits, _) = split_scan(&scan, change, false).await;
            assert!(matches!(outcome, Outcome::Handled) && edits.is_empty());
        }
        let tagged = serde_json::json!({"custom_fields": [{"field": 3, "value": true}]});
        let (outcome, edits, _) = split_scan(&scan, tagged, false).await;
        assert!(matches!(outcome, Outcome::Reread(_)) && edits.is_empty());
        let (outcome, edits, _) = split_scan(&scan, serde_json::json!({"title": "new"}), false).await;
        assert!(matches!(outcome, Outcome::Handled) && edits.len() == 1, "a new title does not stop the split");
        let (outcome, edits, _) = split_scan(&scan, serde_json::json!({"content": "later"}), true).await;
        assert!(matches!(outcome, Outcome::Reread(fresh) if fresh.content == "later") && edits.is_empty());
    }

    #[test]
    fn printed_numbers_put_grouped_pages_in_order() {
        // "*" stands for a page without a number that starts a document.
        let pages = |numbers: &[&str]| -> Vec<Fingerprint> {
            numbers.iter().map(|n| Fingerprint { line: String::new(), printed: printed(n), starts: *n == "*" }).collect()
        };
        let sorted = |numbers: &[&str], mut groups: Vec<Vec<u32>>| {
            sort_by_printed(&mut groups, &pages(numbers));
            ranges(&groups)
        };
        assert_eq!(sorted(&["", "2/5", "3/5", "5/5", "4/5"], vec![vec![1, 2, 3, 4, 5]]), "1-3+5+4");
        assert_eq!(sorted(&["3/3", "2/3", "1/3", "1/1"], vec![vec![1, 2, 3], vec![4]]), "3+2+1,4");
        assert_eq!(sorted(&["2/2", "", "1/2"], vec![vec![1, 3], vec![2]]), "3+1,2");
        assert_eq!(sorted(&["1/2", "2/2", "1/2", "2/2"], vec![vec![1, 2, 3, 4]]), "1-4", "repeated numbers are two numberings");
        assert_eq!(sorted(&["1/5", "5/5", "3/5"], vec![vec![1, 2, 3]]), "1-3", "a gap: numbers are misread or pages missing");
        assert_eq!(sorted(&["2", "1"], vec![vec![1, 2]]), "1-2", "no totals");
        assert_eq!(sorted(&["2/2", "", "1/2", "", "1/1"], vec![vec![1, 2, 3, 4], vec![5]]), "3-4+1-2,5", "blank backs move along");
        assert_eq!(sorted(&["", "2/2", "1/2"], vec![vec![1, 2, 3]]), "1-3", "a cover letter without a number: the jump is not confirmed");

        for (numbers, apart) in [
            (vec!["1/2", "*", "2/2"], true), (vec!["1/2", "1/1", "2/2"], true), (vec!["2/2", "1/2"], true), (vec!["3/5", "5/5", "4/5"], true),
            (vec!["1/2", "2/2", "1/2", "2/2"], false), (vec!["1/2", "", "2/2", "", "*"], false), (vec!["1/2", "", "1/2", "2/2"], false), (vec!["1/3", "", "1/2"], false), (vec!["1", "", "2"], false),
        ] {
            assert_eq!(out_of_order(&pages(&numbers)), apart, "{:?}", numbers);
            assert_eq!(group_prompt(&pages(&numbers)).contains(PAGES_APART), apart);
        }
    }
}
