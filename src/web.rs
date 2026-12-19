use crate::config;
use crate::status::Status;
use chrono::{DateTime, Local};

const STYLE: &str = include_str!("web/style.css");

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn time(t: &DateTime<Local>) -> String {
    format!("<time datetime=\"{}\">{}</time>", t.to_rfc3339(), t.format("%Y-%m-%d %H:%M:%S"))
}

fn page(title: &str, current: &str, body: &str) -> String {
    let nav = [("/", "Status"), ("/config", "Config")]
        .iter()
        .map(|(href, label)| {
            let current = if *href == current { " aria-current=\"page\"" } else { "" };
            format!("<a href=\"{}\"{}>{}</a>", href, current, label)
        })
        .collect::<String>();
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{} · doclytics</title><style>{}</style></head><body><header><h1>doclytics</h1><nav>{}</nav></header><main>{}</main></body></html>",
        escape(title), STYLE, nav, body
    )
}

pub fn status_page(s: &Status) -> String {
    let last_run = s.last_run.as_ref().map(time).unwrap_or_else(|| "not yet".to_string());
    let errors = if s.recent_errors.is_empty() {
        "<p class=\"ok\">No errors since start.</p>".to_string()
    } else {
        let items: String = s.recent_errors.iter().map(|(t, m)| format!("<li>{}{}</li>", time(t), escape(m))).collect();
        format!("<ul class=\"errors\">{}</ul>", items)
    };
    let body = format!(
        "<section><h2>Activity</h2><dl class=\"stats\">\
         <div><dt>Last run</dt><dd>{}</dd></div>\
         <div><dt>Documents processed</dt><dd class=\"num\">{}</dd></div>\
         <div><dt>Documents failed</dt><dd class=\"num{}\">{}</dd></div>\
         <div><dt>Errors logged</dt><dd class=\"num\">{}</dd></div></dl>\
         <p class=\"note\">Since start at {}, version <code>{}</code>. Counts live in memory and reset on restart. \
         A document counts as failed when an error was logged while it was processed.</p></section>\
         <section><h2>Recent errors</h2>{}</section>",
        last_run,
        s.processed,
        if s.failed > 0 { " danger" } else { "" },
        s.failed,
        s.errors_total,
        time(&s.started),
        env!("CARGO_PKG_VERSION"),
        errors
    );
    page("Status", "/", &body)
}

const MODES: &[(&str, &str)] = &[("off", "off"), ("existing", "existing · only what paperless has"), ("create", "create · add what is missing")];

pub fn current(key: &str) -> String {
    let value = config::var(key).unwrap_or_default();
    if !config::MODE_KEYS.contains(&key) {
        return value;
    }
    let value = value.trim().to_lowercase();
    if value.is_empty() { "existing".to_string() } else { value }
}

pub enum Notice {
    None,
    Saved,
    Error(String),
}

pub fn config_page(notice: &Notice) -> String {
    let field = |key: &str, label: &str, help: &str, control: &dyn Fn(&str, &str) -> String| {
        let env = config::set_by_env(key);
        let disabled = if env { " disabled" } else { "" };
        let help = if env { format!("Set by the environment variable <code>{}</code>; edit it there.", key) } else { help.to_string() };
        format!(
            "<div class=\"field\"><label for=\"{k}\">{}</label>{}<p class=\"note\">{}</p></div>",
            label,
            control(key, disabled),
            help,
            k = key
        )
    };
    let fallback = config::var("OLLAMA_MODEL").filter(|m| !m.is_empty()).unwrap_or_else(|| "llama2:13b".to_string());
    let text = |key: &str, disabled: &str| {
        format!("<input id=\"{k}\" name=\"{k}\" value=\"{}\" placeholder=\"{}\"{}>", escape(&current(key)), escape(&fallback), disabled, k = key)
    };
    let prompt = |key: &str, disabled: &str| format!("<textarea id=\"{k}\" name=\"{k}\" rows=\"10\"{}>{}</textarea>", disabled, escape(&current(key)), k = key);
    let mode = |key: &str, disabled: &str| {
        let value = current(key);
        let options: String = MODES
            .iter()
            .map(|(v, label)| format!("<option value=\"{}\"{}>{}</option>", v, if *v == value { " selected" } else { "" }, label))
            .collect();
        format!("<select id=\"{k}\" name=\"{k}\"{}>{}</select>", disabled, options, k = key)
    };
    let notice = match notice {
        Notice::None => String::new(),
        Notice::Saved => "<p class=\"banner ok\" role=\"status\">Saved. The model and the prompt apply from the next document, what to fill from the next run or webhook.</p>".to_string(),
        Notice::Error(e) => format!("<p class=\"banner danger\" role=\"alert\">Not saved: {}</p>", escape(e)),
    };
    let path = config::path().map(|p| p.display().to_string()).unwrap_or_default();
    let body = format!(
        "{}<form method=\"post\" action=\"/config\"><section><h2>LLM</h2>{}{}</section>\
         <section><h2>What to fill</h2>{}{}{}{}</section>\
         <button type=\"submit\">Save</button>\
         <p class=\"note\">Writes <code>{}</code>; other keys and comments stay. An environment variable overrides the file.</p></form>",
        notice,
        field("LLM_MODEL", "Model", "As the provider spells it. Checked against the provider's model list before saving. Empty: <code>OLLAMA_MODEL</code>.", &text),
        field("BASE_PROMPT", "Prompt", "Rules for the model. Doclytics adds the fields and choices itself. Empty: the built-in rules for <code>LANGUAGE</code>.", &prompt),
        field("DOCLYTICS_EXTRACT_CUSTOM_FIELDS", "Custom fields", "", &mode),
        field("DOCLYTICS_EXTRACT_TAGS", "Tags", "", &mode),
        field("DOCLYTICS_EXTRACT_DOCUMENT_TYPE", "Document type", "", &mode),
        field("DOCLYTICS_EXTRACT_CORRESPONDENT", "Correspondent", "", &mode),
        escape(&path)
    );
    page("Config", "/config", &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn status_page_escapes_errors() {
        let s = Status {
            started: Local::now(),
            last_run: None,
            processed: 3,
            failed: 1,
            errors_total: 1,
            recent_errors: VecDeque::from([(Local::now(), "<script>x</script> & \"y\"".to_string())]),
        };
        let html = status_page(&s);
        assert!(html.contains("&lt;script&gt;x&lt;/script&gt; &amp; &quot;y&quot;"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("not yet"));
    }

    #[test]
    fn config_page_escapes_errors() {
        let html = config_page(&Notice::Error("<b>bad</b>".into()));
        assert!(html.contains("Not saved: &lt;b&gt;bad&lt;/b&gt;"));
        assert!(html.contains("name=\"DOCLYTICS_EXTRACT_TAGS\""));
    }
}
