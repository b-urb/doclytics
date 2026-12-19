use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use reqwest::Client;
use serde_json::{json, Value};

pub struct LlmClient {
    http: Client,
    base_url: String,
    url: String,
    zdr: bool,
    reasoning_effort: Option<String>,
    temperature: Option<f64>,
    pub context_tokens: usize,
}

pub struct LlmConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub zdr: bool,
    pub reasoning_effort: Option<String>,
    /// None: not sent, for models that refuse it.
    pub temperature: Option<f64>,
    pub context_tokens: usize,
}

impl LlmConfig {
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let base_url = var("LLM_BASE_URL").filter(|v| !v.is_empty()).unwrap_or_else(|| {
            let secure = var("OLLAMA_SECURE_ENDPOINT").and_then(|v| v.parse::<bool>().ok()).unwrap_or(false);
            let host = var("OLLAMA_HOST").unwrap_or_else(|| "localhost".to_string());
            let port = var("OLLAMA_PORT").and_then(|v| v.parse::<u16>().ok()).unwrap_or(11434);
            format!("{}://{}:{}/v1", if secure { "https" } else { "http" }, host, port)
        });
        let zdr = match var("DOCLYTICS_ZDR").map(|v| v.trim().to_lowercase()) {
            None => false,
            Some(v) => match v.as_str() {
                "true" | "1" | "yes" => true,
                "false" | "0" | "no" | "" => false,
                _ => return Err(format!("DOCLYTICS_ZDR must be true or false, got {:?}", v)),
            },
        };
        let temperature = match var("LLM_TEMPERATURE").map(|v| v.trim().to_lowercase()).as_deref() {
            None | Some("") => Some(0.0),
            Some("none") => None,
            Some(v) => Some(v.parse().ok().filter(|t: &f64| (0.0..=2.0).contains(t)).ok_or_else(|| format!("LLM_TEMPERATURE must be a number from 0 to 2, or none, got {:?}", v))?),
        };
        let context_tokens = match var("LLM_CONTEXT").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
            None => 4096,
            Some(v) => v.parse().ok().filter(|n| *n >= 2048).ok_or_else(|| format!("LLM_CONTEXT must be a number of tokens, at least 2048, got {:?}", v))?,
        };
        Ok(LlmConfig {
            temperature,
            context_tokens,
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: var("LLM_API_KEY").map(|k| k.trim().to_string()).filter(|k| !k.is_empty()),
            model: var("LLM_MODEL").filter(|m| !m.is_empty()).or_else(|| var("OLLAMA_MODEL")).filter(|m| !m.is_empty()).unwrap_or_else(|| "llama2:13b".to_string()),
            zdr,
            reasoning_effort: var("LLM_REASONING_EFFORT").map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty()),
        })
    }
}

impl LlmClient {
    pub fn new(config: &LlmConfig) -> Self {
        let mut headers = HeaderMap::new();
        if let Some(key) = &config.api_key {
            headers.insert(AUTHORIZATION, HeaderValue::from_str(&format!("Bearer {}", key)).expect("Invalid LLM_API_KEY"));
        }
        LlmClient {
            http: Client::builder().default_headers(headers).build().expect("Failed to build LLM client"),
            base_url: config.base_url.clone(),
            url: format!("{}/chat/completions", config.base_url),
            zdr: config.zdr,
            reasoning_effort: config.reasoning_effort.clone(),
            temperature: config.temperature,
            context_tokens: config.context_tokens,
        }
    }
}

const SEED: u32 = 42;

fn request_body(llm: &LlmClient, model: &str, system: Option<&str>, user: &str, schema: Option<Value>) -> Value {
    let mut messages = Vec::new();
    if let Some(system) = system {
        messages.push(json!({"role": "system", "content": system}));
    }
    messages.push(json!({"role": "user", "content": user}));
    let mut body = json!({"model": model, "messages": messages, "seed": SEED});
    if let Some(temperature) = llm.temperature {
        body["temperature"] = json!(temperature);
    }
    if let Some(schema) = schema {
        body["response_format"] = json!({"type": "json_schema", "json_schema": {"name": "document", "strict": true, "schema": schema}});
    }
    if llm.zdr {
        body["provider"] = json!({"zdr": true, "data_collection": "deny"});
    }
    if let Some(effort) = &llm.reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
    body
}

pub fn response_content(body: &Value) -> Result<String, String> {
    if let Some(err) = body.get("error") {
        return Err(format!("LLM provider error: {}", err));
    }
    let content = body.pointer("/choices/0/message/content").and_then(Value::as_str);
    if content.map_or(true, |c| c.trim().is_empty()) && body.pointer("/choices/0/finish_reason").and_then(Value::as_str) == Some("length") {
        return Err("LLM hit its token limit before answering; a thinking model may need LLM_REASONING_EFFORT=none".to_string());
    }
    content.map(str::to_string).ok_or_else(|| format!("LLM response has no message content: {}", body))
}

pub fn check_model(body: &Value, model: &str) -> Result<(), String> {
    let Some(list) = body["data"].as_array() else {
        return Err(format!("LLM backend returned no model list: {}", body));
    };
    let ids: Vec<&str> = list.iter().filter_map(|m| m["id"].as_str()).collect();
    let bare = |id: &str| id.trim_end_matches(":latest").to_string();
    if ids.iter().any(|id| bare(id) == bare(model)) {
        return Ok(());
    }
    Err(format!("model {:?} is not available; available models: {}", model, if ids.is_empty() { "none".to_string() } else { ids.join(", ") }))
}

pub async fn ensure_model_available(llm: &LlmClient, model: &str) -> Result<(), String> {
    let url = format!("{}/models", llm.base_url);
    let res = llm.http.get(&url).timeout(std::time::Duration::from_secs(30)).send().await
        .map_err(|e| format!("LLM backend unreachable at {}: {}", url, e))?;
    let status = res.status();
    let text = res.text().await.map_err(|e| format!("LLM backend at {} failed: {}", url, e))?;
    if !status.is_success() {
        return Err(format!("LLM backend at {} answered {}: {}", url, status, text));
    }
    let body = serde_json::from_str(&text).map_err(|e| format!("LLM backend at {} returned no model list: {}", url, e))?;
    check_model(&body, model)
}

pub async fn generate_response(
    llm: &LlmClient,
    model: &str,
    system: Option<&str>,
    user: &str,
    schema: Option<Value>,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut body = request_body(llm, model, system, user, schema);
    let res = llm.http.post(&llm.url).json(&body).send().await?;
    let mut status = res.status();
    let mut text = res.text().await?;
    if matches!(status.as_u16(), 400 | 422) && body.get("response_format").is_some() {
        slog_scope::warn!("LLM backend refused the request ({}: {}), trying without structured output and seed", status, text);
        for key in ["response_format", "seed"] {
            body.as_object_mut().map(|b| b.remove(key));
        }
        let res = llm.http.post(&llm.url).json(&body).send().await?;
        status = res.status();
        text = res.text().await?;
    }
    if !status.is_success() {
        return Err(format!("LLM request failed with {}: {}", status, text).into());
    }
    let content = response_content(&serde_json::from_str(&text)?)?;
    slog_scope::debug!("Response from LLM:\n {}", content);
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config(vars: &[(&str, &str)]) -> Result<LlmConfig, String> {
        let map: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        LlmConfig::from_vars(|k| map.get(k).cloned())
    }

    #[test]
    fn legacy_ollama_vars_still_work() {
        let c = config(&[("OLLAMA_HOST", "ollama"), ("OLLAMA_PORT", "1234"), ("OLLAMA_SECURE_ENDPOINT", "true"), ("OLLAMA_MODEL", "m")]).unwrap();
        assert_eq!(c.base_url, "https://ollama:1234/v1");
        assert_eq!(c.model, "m");
        assert!(c.api_key.is_none() && !c.zdr);
        assert_eq!(config(&[]).unwrap().base_url, "http://localhost:11434/v1");
    }

    #[test]
    fn llm_vars_win() {
        let c = config(&[("LLM_BASE_URL", "https://openrouter.ai/api/v1/"), ("LLM_MODEL", "a/b"), ("OLLAMA_MODEL", "m"), ("LLM_API_KEY", "k"), ("DOCLYTICS_ZDR", "TRUE")]).unwrap();
        assert_eq!(c.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(c.model, "a/b");
        assert_eq!(c.api_key.as_deref(), Some("k"));
        assert!(c.zdr);
        assert!(config(&[("DOCLYTICS_ZDR", "maybe")]).is_err());
        assert_eq!(config(&[("LLM_MODEL", ""), ("OLLAMA_MODEL", "m"), ("LLM_API_KEY", " k\n")]).map(|c| (c.model, c.api_key)).unwrap(), ("m".to_string(), Some("k".to_string())));
    }

    fn body(vars: &[(&str, &str)]) -> Value {
        request_body(&LlmClient::new(&config(vars).unwrap()), "m", Some("rules"), "text", Some(json!({"type": "object"})))
    }

    #[test]
    fn requests_are_deterministic_and_carry_the_schema() {
        let b = body(&[]);
        assert_eq!(b["messages"], json!([{"role": "system", "content": "rules"}, {"role": "user", "content": "text"}]));
        assert_eq!((b["temperature"].as_f64(), b["seed"].as_u64()), (Some(0.0), Some(42)));
        assert_eq!(b["response_format"]["json_schema"]["schema"]["type"], "object");
        assert!(body(&[("LLM_TEMPERATURE", "none")]).get("temperature").is_none());
        assert!(config(&[("LLM_TEMPERATURE", "warm")]).is_err());
        assert_eq!(config(&[("LLM_CONTEXT", "32768")]).unwrap().context_tokens, 32768);
        assert!(config(&[("LLM_CONTEXT", "32k")]).is_err());
    }

    #[test]
    fn zdr_sets_provider_preferences() {
        assert!(body(&[]).get("provider").is_none());
        assert_eq!(body(&[("DOCLYTICS_ZDR", "true")])["provider"], json!({"zdr": true, "data_collection": "deny"}));
    }

    #[test]
    fn reasoning_effort_is_sent_only_when_set() {
        assert!(body(&[]).get("reasoning_effort").is_none());
        assert_eq!(body(&[("LLM_REASONING_EFFORT", " None ")])["reasoning_effort"], "none");
        assert!(body(&[("LLM_REASONING_EFFORT", "")]).get("reasoning_effort").is_none());
    }

    #[test]
    fn model_check() {
        let body = json!({"data": [{"id": "llama2:latest"}, {"id": "a/b"}]});
        assert!(check_model(&body, "a/b").is_ok());
        assert!(check_model(&body, "llama2").is_ok());
        assert_eq!(check_model(&body, "x").unwrap_err(), "model \"x\" is not available; available models: llama2:latest, a/b");
        assert!(check_model(&json!({"data": [{"id": "llama2"}]}), "llama2:latest").is_ok());
        assert!(check_model(&json!({"data": []}), "x").unwrap_err().ends_with("none"));
        assert!(check_model(&json!({"error": "x"}), "x").unwrap_err().contains("no model list"));
    }

    #[test]
    fn response_errors_are_errors() {
        assert_eq!(response_content(&json!({"choices": [{"message": {"content": "x"}}]})).unwrap(), "x");
        assert!(response_content(&json!({"error": {"code": 404}})).is_err());
        assert!(response_content(&json!({"choices": [{"message": {"content": null}}]})).is_err());
        assert!(response_content(&json!({"choices": [{"message": {"content": ""}, "finish_reason": "length"}]})).unwrap_err().contains("LLM_REASONING_EFFORT"));
        assert!(response_content(&json!({"choices": [{"message": {"content": null}, "finish_reason": "length"}]})).unwrap_err().contains("LLM_REASONING_EFFORT"));
        assert_eq!(response_content(&json!({"choices": [{"message": {"content": ""}, "finish_reason": "stop"}]})).unwrap(), "");
    }
}
