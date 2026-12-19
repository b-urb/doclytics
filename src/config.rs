use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

pub const KEYS: &[&str] = &[
    "PAPERLESS_TOKEN", "PAPERLESS_BASE_URL", "PAPERLESS_FILTER",
    "LLM_BASE_URL", "LLM_API_KEY", "LLM_MODEL", "LLM_REASONING_EFFORT", "LLM_CONTEXT_TOKENS",
    "OLLAMA_HOST", "OLLAMA_PORT", "OLLAMA_SECURE_ENDPOINT", "OLLAMA_MODEL",
    "BASE_PROMPT", "LANGUAGE", "LOG_LEVEL", "MODE",
    "DOCLYTICS_TAGS", "DOCLYTICS_DOCTYPE", "DOCLYTICS_CORRESPONDENT", "DOCLYTICS_ZDR",
    "DOCLYTICS_WEBHOOK_TOKEN", "DOCLYTICS_PORT", "DOCLYTICS_UI_AUTH",
    "DOCLYTICS_REMOVE_BLANK_PAGES", "DOCLYTICS_BLANK_PAGE_THRESHOLD",
    "DOCLYTICS_SPLIT_DOCUMENTS", "DOCLYTICS_SPLIT_DELETE_ORIGINAL",
];

pub const EDITABLE: &[&str] = &["BASE_PROMPT", "LLM_MODEL", "MODE", "DOCLYTICS_TAGS", "DOCLYTICS_DOCTYPE", "DOCLYTICS_CORRESPONDENT"];
const MODE_KEYS: &[&str] = &["MODE", "DOCLYTICS_TAGS", "DOCLYTICS_DOCTYPE", "DOCLYTICS_CORRESPONDENT"];

static FILE: RwLock<Option<HashMap<String, String>>> = RwLock::new(None);
static PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn load() -> Result<(), String> {
    let explicit = env::var("DOCLYTICS_CONFIG").ok().filter(|p| !p.is_empty());
    let path = explicit.clone().unwrap_or_else(|| "doclytics.toml".to_string());
    let values = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).map_err(|e| format!("{}: {}", path, e))?,
        Err(e) if explicit.is_none() && e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
        Err(e) => return Err(format!("cannot read config file {}: {}", path, e)),
    };
    let _ = PATH.set(PathBuf::from(path));
    *FILE.write().unwrap_or_else(|e| e.into_inner()) = Some(values);
    Ok(())
}

pub fn path() -> Option<&'static PathBuf> {
    PATH.get()
}

pub fn set_by_env(key: &str) -> bool {
    env::var_os(key).is_some()
}

/// Validates the edits (key, value; empty value removes the key), writes them into the config file and reloads it.
pub fn save(edits: &[(&str, String)]) -> Result<(), String> {
    static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    if edits.is_empty() {
        return Ok(());
    }
    let path = path().ok_or("no config file path")?;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {}", path.display(), e)),
    };
    let (new_text, values) = edit(&text, edits)?;
    std::fs::write(path, new_text).map_err(|e| format!("cannot write {}: {}", path.display(), e))?;
    *FILE.write().unwrap_or_else(|e| e.into_inner()) = Some(values);
    Ok(())
}

fn edit(text: &str, edits: &[(&str, String)]) -> Result<(String, HashMap<String, String>), String> {
    let before = parse(text)?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut expected = before.clone();
    for (key, value) in edits {
        if !EDITABLE.contains(key) {
            return Err(format!("{} cannot be edited here", key));
        }
        let value = value.replace("\r\n", "\n");
        let value = if *key == "BASE_PROMPT" { value } else { value.trim().to_string() };
        if MODE_KEYS.contains(key) && !matches!(value.as_str(), "" | "0" | "1" | "2") {
            return Err(format!("{} must be 0, 1 or 2, got {:?}", key.to_lowercase(), value));
        }
        let name = key.to_lowercase();
        let active = lines.iter().position(|l| line_key(l) == Some((&name, false)));
        if value.trim().is_empty() {
            if let Some(i) = active {
                lines.remove(i);
            }
            expected.remove(*key);
            continue;
        }
        let rendered = if MODE_KEYS.contains(key) { value.clone() } else { serde_json::to_string(&value).map_err(|e| e.to_string())? };
        let line = format!("{} = {}", name, rendered);
        match active.or_else(|| lines.iter().position(|l| line_key(l) == Some((&name, true)))) {
            Some(i) => lines[i] = line,
            None => lines.push(line),
        }
        expected.insert(key.to_string(), value);
    }
    let mut new_text = lines.join("\n");
    new_text.push('\n');
    let after = parse(&new_text).map_err(|e| format!("edit would break the file: {}", e))?;
    if after != expected {
        return Err("the file's layout (a multi-line value?) prevents this edit; change it by hand".to_string());
    }
    Ok((new_text, after))
}

fn line_key(line: &str) -> Option<(&str, bool)> {
    let trimmed = line.trim_start();
    let (rest, commented) = match trimmed.strip_prefix('#') {
        Some(rest) => (rest.trim_start(), true),
        None => (trimmed, false),
    };
    let (key, _) = rest.split_once('=')?;
    let key = key.trim_end();
    (!key.is_empty() && key.chars().all(|c| c.is_ascii_lowercase() || c == '_')).then_some((key, commented))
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
    lookup(key, |k| env::var(k).ok(), FILE.read().unwrap_or_else(|e| e.into_inner()).as_ref())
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
    fn edits_keep_comments_and_other_keys() {
        let text = "# my config\npaperless_token = \"t\"\nmode = 1\n# llm_model = \"x\"\nbase_prompt = \"old\"\n";
        let edits = [("LLM_MODEL", "a/b".to_string()), ("MODE", " 2 ".to_string()), ("BASE_PROMPT", "line \"1\"\r\nline 2".to_string()), ("DOCLYTICS_TAGS", "0".to_string())];
        let (out, values) = edit(text, &edits).unwrap();
        assert_eq!(out, "# my config\npaperless_token = \"t\"\nmode = 2\nllm_model = \"a/b\"\nbase_prompt = \"line \\\"1\\\"\\nline 2\"\ndoclytics_tags = 0\n");
        assert_eq!(values["BASE_PROMPT"], "line \"1\"\nline 2");
        assert_eq!(values["PAPERLESS_TOKEN"], "t");
        let (out, values) = edit(&out, &[("BASE_PROMPT", String::new())]).unwrap();
        assert!(!out.contains("base_prompt") && !values.contains_key("BASE_PROMPT"));
    }

    #[test]
    fn rejects_bad_edits() {
        assert!(edit("", &[("MODE", "3".to_string())]).unwrap_err().contains("0, 1 or 2"));
        assert!(edit("", &[("PAPERLESS_TOKEN", "x".to_string())]).is_err());
        let multiline = "base_prompt = \"\"\"\nold\n\"\"\"\n";
        assert!(edit(multiline, &[("BASE_PROMPT", "new".to_string())]).is_err());
    }

    #[test]
    fn example_file_parses() {
        let text = include_str!("../example/doclytics.toml");
        let uncommented: String = text.lines().map(|l| l.strip_prefix("# ").filter(|r| r.contains(" = ")).unwrap_or(l)).collect::<Vec<_>>().join("\n");
        assert_eq!(parse(&uncommented).unwrap().len(), KEYS.len());
    }
}
