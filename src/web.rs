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
    let nav = [("/", "Status")]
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
}
