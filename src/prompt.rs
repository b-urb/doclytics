use crate::llm_api::{generate_response, LlmClient, LlmError};

const CUT: &str = "\n[...]\n";
const ATTEMPTS: usize = 3;
/// With less text than this per page, a split check would guess.
const MIN_PAGE_TOKENS: usize = 50;

/// Thirds of a token, estimated high so that a fitted prompt fits without the model's tokenizer.
fn weight(c: char) -> usize {
    match c {
        ' ' => 1,
        c if c.is_uppercase() && c < '\u{250}' => 2,
        c if c.is_alphabetic() && c < '\u{250}' => 1,
        _ => 3,
    }
}

pub fn tokens(text: &str) -> usize {
    text.chars().map(weight).sum::<usize>().div_ceil(3)
}

/// Tokens a prompt may use: the context less room for the answer.
pub fn budget(context: usize) -> usize {
    context - (context / 4).min(4096)
}

/// Bytes the longest run of characters within `room` tokens takes.
fn run_length(chars: impl Iterator<Item = char>, room: usize) -> usize {
    let mut left = room * 3;
    chars.take_while(|&c| {
        let fits = weight(c) <= left;
        left = left.saturating_sub(weight(c));
        fits
    }).map(char::len_utf8).sum()
}

pub fn head(text: &str, room: usize) -> &str {
    &text[..run_length(text.chars(), room)]
}

fn tail(text: &str, room: usize) -> &str {
    &text[text.len() - run_length(text.chars().rev(), room)..]
}

/// The whole text when it fits into `room` tokens, else its start and its last page. Paperless's content has no page breaks, so the last page is taken as one and a half average ones.
pub fn fit(text: &str, pages: Option<usize>, room: usize) -> String {
    let total = tokens(text);
    if total <= room {
        return text.to_string();
    }
    let room = room.saturating_sub(tokens(CUT));
    let last_page = (total * 3 / 2 / pages.unwrap_or(1).max(1)).min(room / 4);
    format!("{}{}{}", head(text, room - last_page), CUT, tail(text, last_page))
}

/// Tokens of text each page gets in a split check, None without a known context.
pub fn page_room(instructions: &str, pages: usize, context: Option<usize>) -> Result<Option<usize>, String> {
    let Some(context) = context else { return Ok(None) };
    let room = budget(context).saturating_sub(tokens(instructions)) / pages.max(1);
    if room < MIN_PAGE_TOKENS {
        return Err(format!("{} pages leave {} tokens per page in a context of {} tokens, too few to tell documents apart", pages, room, context));
    }
    Ok(Some(room))
}

/// Asks about a document, with as much of its text as the context holds. A prompt the backend still refuses is sent again with half the text.
pub async fn ask_about(llm: &LlmClient, model: &str, instructions: &str, text: &str, pages: Option<usize>) -> Result<String, LlmError> {
    let total = tokens(text);
    let mut room = match llm.context_tokens(model).await {
        None => total,
        Some(context) => match budget(context).checked_sub(tokens(instructions)) {
            Some(room) if room > 0 => room.min(total),
            _ => return Err(LlmError::setup(format!("the instructions alone need about {} tokens, the context of {} tokens has room for {}", tokens(instructions), context, budget(context)))),
        },
    };
    let mut attempt = 1;
    loop {
        if room < total {
            slog_scope::info!("Document text cut from about {} to {} tokens to fit the context", total, room);
        }
        match generate_response(llm, model, format!("{}{}", instructions, fit(text, pages, room))).await {
            Err(e) if e.refused() && attempt < ATTEMPTS && room > 1 => slog_scope::warn!("{}; trying again with half the document text", e),
            result => return result,
        }
        attempt += 1;
        room /= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_keeps_its_start_and_last_page() {
        let pages: Vec<String> = (1..=60).map(|n| format!("Seite {} Überweisung über 1.234,56 € für Müller\n{}", n, "Straße und Größe ".repeat(100))).collect();
        let text = pages.concat() + "Gesamtbetrag";
        for context in [4096, 32768] {
            let fitted = fit(&text, Some(60), budget(context));
            assert!(tokens(&fitted) <= budget(context) && tokens(&fitted) > budget(context) * 9 / 10, "{}", tokens(&fitted));
            assert!(fitted.starts_with("Seite 1 ") && fitted.contains(CUT) && fitted.ends_with("Gesamtbetrag"));
            assert!(fitted.contains("Seite 60 ") || context == 4096);
        }
        assert_eq!(fit("short €", None, 100), "short €");
        assert!(tokens(&fit(&text, None, 0)) <= tokens(CUT));
    }

    #[test]
    fn page_room_needs_enough_text_per_page() {
        assert_eq!(page_room("x", 30, None), Ok(None));
        assert!(page_room("x", 30, Some(4096)).unwrap().unwrap() >= MIN_PAGE_TOKENS);
        assert!(page_room("x", 30, Some(1024)).unwrap_err().contains("30 pages"));
    }
}
