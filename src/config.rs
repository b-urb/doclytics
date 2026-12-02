use std::collections::HashMap;
use std::env;
use std::sync::OnceLock;

pub const KEYS: &[&str] = &[
    "PAPERLESS_TOKEN", "PAPERLESS_BASE_URL", "PAPERLESS_FILTER",
    "LLM_BASE_URL", "LLM_API_KEY", "LLM_MODEL",
    "OLLAMA_HOST", "OLLAMA_PORT", "OLLAMA_SECURE_ENDPOINT", "OLLAMA_MODEL",
    "BASE_PROMPT", "LANGUAGE", "LOG_LEVEL", "MODE",
    "DOCLYTICS_TAGS", "DOCLYTICS_DOCTYPE", "DOCLYTICS_CORRESPONDENT", "DOCLYTICS_ZDR",
    "DOCLYTICS_WEBHOOK_TOKEN", "DOCLYTICS_PORT", "DOCLYTICS_UI_AUTH",
    "DOCLYTICS_REMOVE_BLANK_PAGES", "DOCLYTICS_BLANK_PAGE_THRESHOLD",
    "DOCLYTICS_SPLIT_DOCUMENTS", "DOCLYTICS_SPLIT_DELETE_ORIGINAL",
];

static FILE: OnceLock<HashMap<String, String>> = OnceLock::new();

pub fn load() -> Result<(), String> {
    let explicit = env::var("DOCLYTICS_CONFIG").ok().filter(|p| !p.is_empty());
    let path = explicit.clone().unwrap_or_else(|| "doclytics.toml".to_string());
    let values = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).map_err(|e| format!("{}: {}", path, e))?,
        Err(e) if explicit.is_none() && e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
        Err(e) => return Err(format!("cannot read config file {}: {}", path, e)),
    };
    let _ = FILE.set(values);
    Ok(())
}

pub fn parse(text: &str) -> Result<HashMap<String, String>, String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    table.into_iter().map(|(key, value)| {
        let name = key.to_uppercase();
        if !KEYS.contains(&name.as_str()) || key != key.to_lowercase() {
            return Err(format!("unknown key {:?}", key));
        }
        let value = match value {
            toml::Value::String(s) => s,
            toml::Value::Integer(i) => i.to_string(),
            toml::Value::Boolean(b) => b.to_string(),
            other => return Err(format!("{}: expected a string, integer or boolean, got {}", key, other.type_str())),
        };
        Ok((name, value))
    }).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Off,
    DryRun,
    On,
}

pub fn action(var: impl Fn(&str) -> Option<String>, key: &str) -> Result<Action, String> {
    match var(key).map(|v| v.trim().to_lowercase()).as_deref() {
        None | Some("false" | "0" | "no" | "") => Ok(Action::Off),
        Some("true" | "1" | "yes") => Ok(Action::On),
        Some("dry-run") => Ok(Action::DryRun),
        Some(v) => Err(format!("{} must be true, false or dry-run, got {:?}", key, v)),
    }
}

pub fn var(key: &str) -> Option<String> {
    lookup(key, |k| env::var(k).ok(), FILE.get())
}

fn lookup(key: &str, env: impl Fn(&str) -> Option<String>, file: Option<&HashMap<String, String>>) -> Option<String> {
    env(key).or_else(|| file?.get(key).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_overrides_file() {
        let file = parse("paperless_base_url = \"http://file\"\nollama_port = 1234\ndoclytics_zdr = true").unwrap();
        let env = |k: &str| (k == "PAPERLESS_BASE_URL").then(|| "http://env".to_string());
        assert_eq!(lookup("PAPERLESS_BASE_URL", env, Some(&file)).as_deref(), Some("http://env"));
        assert_eq!(lookup("OLLAMA_PORT", env, Some(&file)).as_deref(), Some("1234"));
        assert_eq!(lookup("DOCLYTICS_ZDR", env, Some(&file)).as_deref(), Some("true"));
        assert_eq!(lookup("LLM_MODEL", env, Some(&file)), None);
        assert_eq!(lookup("LLM_MODEL", env, None), None);
    }

    #[test]
    fn rejects_unknown_keys_and_tables() {
        assert!(parse("paperles_token = \"x\"").unwrap_err().contains("unknown key"));
        assert!(parse("PAPERLESS_TOKEN = \"x\"").is_err());
        assert!(parse("[paperless]\ntoken = \"x\"").is_err());
    }

    #[test]
    fn example_file_parses() {
        let text = include_str!("../example/doclytics.toml");
        let uncommented: String = text.lines().map(|l| l.strip_prefix("# ").filter(|r| r.contains(" = ")).unwrap_or(l)).collect::<Vec<_>>().join("\n");
        assert_eq!(parse(&uncommented).unwrap().len(), KEYS.len());
    }
}
