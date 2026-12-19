use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

pub const KEYS: &[&str] = &[
    "PAPERLESS_TOKEN", "PAPERLESS_BASE_URL", "PAPERLESS_FILTER",
    "LLM_BASE_URL", "LLM_API_KEY", "LLM_MODEL", "LLM_REASONING_EFFORT",
    "OLLAMA_HOST", "OLLAMA_PORT", "OLLAMA_SECURE_ENDPOINT", "OLLAMA_MODEL",
    "LLM_TEMPERATURE", "LLM_CONTEXT",
    "BASE_PROMPT", "LANGUAGE", "LOG_LEVEL", "DOCLYTICS_ZDR",
    "DOCLYTICS_EXTRACT_CUSTOM_FIELDS", "DOCLYTICS_EXTRACT_FIELDS", "DOCLYTICS_EXTRACT_TAGS",
    "DOCLYTICS_EXTRACT_DOCUMENT_TYPE", "DOCLYTICS_EXTRACT_CORRESPONDENT",
    "DOCLYTICS_WEBHOOK_TOKEN", "DOCLYTICS_PORT", "DOCLYTICS_UI_AUTH",
    "DOCLYTICS_REMOVE_BLANK_PAGES", "DOCLYTICS_BLANK_PAGE_THRESHOLD",
    "DOCLYTICS_SPLIT_DOCUMENTS", "DOCLYTICS_SPLIT_DELETE_ORIGINAL",
];

pub const MODE_KEYS: &[&str] = &["DOCLYTICS_EXTRACT_CUSTOM_FIELDS", "DOCLYTICS_EXTRACT_TAGS", "DOCLYTICS_EXTRACT_DOCUMENT_TYPE", "DOCLYTICS_EXTRACT_CORRESPONDENT"];
pub const EDITABLE: &[&str] = &["BASE_PROMPT", "LLM_MODEL", "DOCLYTICS_EXTRACT_CUSTOM_FIELDS", "DOCLYTICS_EXTRACT_TAGS", "DOCLYTICS_EXTRACT_DOCUMENT_TYPE", "DOCLYTICS_EXTRACT_CORRESPONDENT"];

/// Settings of version 2 and what replaced them.
const REPLACED: &[(&str, &str)] = &[
    ("MODE", "DOCLYTICS_EXTRACT_CUSTOM_FIELDS"),
    ("DOCLYTICS_TAGS", "DOCLYTICS_EXTRACT_TAGS"),
    ("DOCLYTICS_DOCTYPE", "DOCLYTICS_EXTRACT_DOCUMENT_TYPE"),
    ("DOCLYTICS_CORRESPONDENT", "DOCLYTICS_EXTRACT_CORRESPONDENT"),
];

/// Keys with this prefix sit in the file's `[extract]` table, the others at its top level.
const EXTRACT: &str = "DOCLYTICS_EXTRACT_";

fn file_key(key: &str) -> (Option<&'static str>, String) {
    match key.strip_prefix(EXTRACT) {
        Some(name) => (Some("extract"), name.to_lowercase()),
        None => (None, key.to_lowercase()),
    }
}

fn replaced(key: &str) -> Option<String> {
    let (_, new) = REPLACED.iter().find(|(old, _)| *old == key)?;
    Some(format!("{} was removed in version 3: set {} to off, existing or create instead (environment variable, or {} under [extract] in the config file)", key, new, file_key(new).1))
}

fn check_env(env: impl Fn(&str) -> Option<String>) -> Result<(), String> {
    let old: Vec<String> = REPLACED.iter().filter(|(key, _)| env(key).is_some_and(|v| !v.is_empty())).filter_map(|(key, _)| replaced(key)).collect();
    if old.is_empty() { Ok(()) } else { Err(old.join("\n")) }
}

static FILE: RwLock<Option<HashMap<String, String>>> = RwLock::new(None);
static PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn load() -> Result<(), String> {
    check_env(|k| env::var(k).ok())?;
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
    crate::extract::Modes::from_vars(|k| values.get(k).cloned())?;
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
        if MODE_KEYS.contains(key) {
            crate::extract::mode(key, Some(&value))?;
        }
        let (section, name) = file_key(key);
        let find = |lines: &[String], commented: bool| {
            let mut in_extract = false;
            lines.iter().position(|l| {
                in_extract |= is_extract_header(l);
                in_extract == section.is_some() && line_key(l) == Some((&name, commented))
            })
        };
        let active = find(&lines, false);
        if value.trim().is_empty() {
            if let Some(i) = active {
                lines.remove(i);
            }
            expected.remove(*key);
            continue;
        }
        let line = format!("{} = {}", name, serde_json::to_string(&value).map_err(|e| e.to_string())?);
        match active.or_else(|| find(&lines, true)) {
            Some(i) => lines[i] = line,
            None => {
                let header = lines.iter().position(|l| is_extract_header(l));
                match (section, header) {
                    (None, Some(i)) => lines.insert(i, line),
                    (None, None) => lines.push(line),
                    (Some(_), Some(i)) => lines.insert(i + 1, line),
                    (Some(table), None) => lines.extend([String::new(), format!("[{}]", table), line]),
                }
            }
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

/// The only table the file may have.
fn is_extract_header(line: &str) -> bool {
    let header = line.split('#').next().unwrap_or_default().trim();
    header.strip_prefix('[').and_then(|h| h.strip_suffix(']')).is_some_and(|name| name.trim() == "extract")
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
    let mut values = HashMap::new();
    for (key, value) in table {
        match value {
            toml::Value::Table(extract) if key == "extract" => {
                for (key, value) in extract {
                    insert(&mut values, &format!("extract.{}", key), format!("{}{}", EXTRACT, key.to_uppercase()), &key, value)?;
                }
            }
            value if key.to_uppercase().starts_with(EXTRACT) => {
                return Err(format!("{}: in the file this is {} = {} under [extract]", key, key[EXTRACT.len()..].to_lowercase(), value));
            }
            value => insert(&mut values, &key, key.to_uppercase(), &key, value)?,
        }
    }
    Ok(values)
}

fn insert(values: &mut HashMap<String, String>, shown: &str, name: String, key: &str, value: toml::Value) -> Result<(), String> {
    if let Some(message) = replaced(&name) {
        return Err(message);
    }
    if !KEYS.contains(&name.as_str()) || key != key.to_lowercase() {
        return Err(format!("unknown key {:?}", shown));
    }
    let value = match value {
        toml::Value::String(s) => s,
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => f.to_string(),
        toml::Value::Boolean(b) => b.to_string(),
        other => return Err(format!("{}: expected a string, number or boolean, got {}", shown, other.type_str())),
    };
    values.insert(name, value);
    Ok(())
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
    fn extract_table_maps_to_its_variables() {
        let file = parse("llm_model = \"m\"\n[extract]\ntags = \"create\"\n").unwrap();
        assert_eq!(file["DOCLYTICS_EXTRACT_TAGS"], "create");
        assert!(parse("[extract]\ntag = \"create\"").unwrap_err().contains("extract.tag"));
        assert!(parse("doclytics_extract_tags = \"off\"").unwrap_err().contains("under [extract]"));
    }

    #[test]
    fn replaced_settings_name_their_successor() {
        assert!(check_env(|_| None).is_ok());
        assert!(check_env(|k| (k == "MODE").then(String::new)).is_ok(), "empty counts as unset");
        let error = check_env(|k| ["MODE", "DOCLYTICS_DOCTYPE"].contains(&k).then(|| "2".to_string())).unwrap_err();
        assert!(error.contains("DOCLYTICS_EXTRACT_CUSTOM_FIELDS") && error.contains("DOCLYTICS_EXTRACT_DOCUMENT_TYPE"), "{}", error);
        assert!(parse("doclytics_tags = 1").unwrap_err().contains("DOCLYTICS_EXTRACT_TAGS"));
    }

    #[test]
    fn edits_keep_comments_and_other_keys() {
        let text = "# my config\npaperless_token = \"t\"\n# llm_model = \"x\"\nbase_prompt = \"old\"\n\n[extract] # what to fill\n# tags = \"existing\"\ncorrespondent = \"off\"\n";
        let edits = [("LLM_MODEL", "a/b".to_string()), ("DOCLYTICS_EXTRACT_TAGS", " create ".to_string()), ("BASE_PROMPT", "line \"1\"\r\nline 2".to_string()), ("DOCLYTICS_EXTRACT_DOCUMENT_TYPE", "off".to_string()), ("DOCLYTICS_EXTRACT_CORRESPONDENT", "".to_string())];
        let (out, values) = edit(text, &edits).unwrap();
        assert_eq!(out, "# my config\npaperless_token = \"t\"\nllm_model = \"a/b\"\nbase_prompt = \"line \\\"1\\\"\\nline 2\"\n\n[extract] # what to fill\ndocument_type = \"off\"\ntags = \"create\"\n");
        assert_eq!(values["BASE_PROMPT"], "line \"1\"\nline 2");
        assert_eq!(values["DOCLYTICS_EXTRACT_TAGS"], "create");
        let (out, values) = edit(&out, &[("BASE_PROMPT", String::new())]).unwrap();
        assert!(!out.contains("base_prompt") && !values.contains_key("BASE_PROMPT"));
        let (out, _) = edit("log_level = \"info\"", &[("DOCLYTICS_EXTRACT_TAGS", "off".to_string()), ("LLM_MODEL", "m".to_string())]).unwrap();
        assert_eq!(out, "log_level = \"info\"\n\nllm_model = \"m\"\n[extract]\ntags = \"off\"\n");
    }

    #[test]
    fn rejects_bad_edits() {
        assert!(edit("", &[("DOCLYTICS_EXTRACT_TAGS", "2".to_string())]).unwrap_err().contains("off, existing or create"));
        assert!(edit("", &[("PAPERLESS_TOKEN", "x".to_string())]).is_err());
        let multiline = "base_prompt = \"\"\"\nold\n\"\"\"\n";
        assert!(edit(multiline, &[("BASE_PROMPT", "new".to_string())]).is_err());
        let bracketed = "base_prompt = \"\"\"\nold\n[Rules]\n\"\"\"\nllm_model = \"a\"\n";
        assert!(edit(bracketed, &[("LLM_MODEL", "b".to_string())]).unwrap().0.contains("llm_model = \"b\""));
        assert!(edit("extract = { tags = \"off\" }", &[("DOCLYTICS_EXTRACT_TAGS", "create".to_string())]).is_err());
    }

    #[test]
    fn example_file_parses() {
        let text = include_str!("../example/doclytics.toml");
        let uncommented: String = text.lines().map(|l| l.strip_prefix("# ").filter(|r| r.contains(" = ")).unwrap_or(l)).collect::<Vec<_>>().join("\n");
        assert_eq!(parse(&uncommented).unwrap().len(), KEYS.len());
    }
}
