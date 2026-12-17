use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use reqwest::Client;
use serde_json::{json, Value};

pub struct LlmClient {
    http: Client,
    base_url: String,
    url: String,
    zdr: bool,
    reasoning_effort: Option<String>,
}

pub struct LlmConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub zdr: bool,
    pub reasoning_effort: Option<String>,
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
        Ok(LlmConfig {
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
        }
    }
}

pub fn request_body(model: &str, prompt: &str, zdr: bool, reasoning_effort: Option<&str>) -> Value {
    let mut body = json!({
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
    });
    if zdr {
        body["provider"] = json!({"zdr": true, "data_collection": "deny"});
    }
    if let Some(effort) = reasoning_effort {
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
    model: &String,
    prompt: String,
) -> Result<String, Box<dyn std::error::Error>> {
    let res = llm.http.post(&llm.url).json(&request_body(model, &prompt, llm.zdr, llm.reasoning_effort.as_deref())).send().await?;
    let status = res.status();
    let text = res.text().await?;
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

    #[test]
    fn zdr_sets_provider_preferences() {
        assert!(request_body("m", "p", false, None).get("provider").is_none());
        let body = request_body("m", "p", true, None);
        assert_eq!(body["provider"]["zdr"], true);
        assert_eq!(body["provider"]["data_collection"], "deny");
    }

    #[test]
    fn reasoning_effort_is_sent_only_when_set() {
        assert!(request_body("m", "p", false, None).get("reasoning_effort").is_none());
        assert_eq!(request_body("m", "p", false, Some("none"))["reasoning_effort"], "none");
        assert_eq!(config(&[("LLM_REASONING_EFFORT", " None ")]).unwrap().reasoning_effort.as_deref(), Some("none"));
        assert!(config(&[("LLM_REASONING_EFFORT", "")]).unwrap().reasoning_effort.is_none());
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
