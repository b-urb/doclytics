use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use reqwest::Client;
use serde_json::{json, Value};

pub struct LlmClient {
    http: Client,
    base_url: String,
    url: String,
    zdr: bool,
    reasoning_effort: Option<String>,
    context_tokens: Option<usize>,
}

pub struct LlmConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub zdr: bool,
    pub reasoning_effort: Option<String>,
    pub context_tokens: Option<usize>,
}

#[derive(Debug)]
pub struct LlmError {
    message: String,
    status: Option<u16>,
    document_suspect: bool,
}

impl LlmError {
    fn connection(e: reqwest::Error) -> Self {
        LlmError { message: e.to_string(), status: None, document_suspect: false }
    }

    /// 500 counts because a document can crash the model; rate limits, credit and gateway errors have nothing to do with it.
    fn status(status: u16, message: String) -> Self {
        LlmError { message, status: Some(status), document_suspect: matches!(status, 400 | 413 | 500) }
    }

    /// The backend answered, but not with anything usable.
    fn answer(message: String, document_suspect: bool) -> Self {
        LlmError { message, status: None, document_suspect }
    }

    /// A problem with the configuration that every document would meet.
    pub fn setup(message: String) -> Self {
        LlmError { message, status: None, document_suspect: false }
    }

    /// The backend refused this request, as it does with a prompt longer than the context.
    pub fn refused(&self) -> bool {
        matches!(self.status, Some(400 | 413))
    }
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LlmError {}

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
        let context_tokens = match var("LLM_CONTEXT_TOKENS").filter(|v| !v.trim().is_empty()) {
            None => None,
            Some(v) => Some(v.trim().parse().ok().filter(|&n| n > 0).ok_or_else(|| format!("LLM_CONTEXT_TOKENS must be a whole number above 0, got {:?}", v))?),
        };
        Ok(LlmConfig {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: var("LLM_API_KEY").map(|k| k.trim().to_string()).filter(|k| !k.is_empty()),
            model: var("LLM_MODEL").filter(|m| !m.is_empty()).or_else(|| var("OLLAMA_MODEL")).filter(|m| !m.is_empty()).unwrap_or_else(|| "llama2:13b".to_string()),
            zdr,
            reasoning_effort: var("LLM_REASONING_EFFORT").map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty()),
            context_tokens,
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
            context_tokens: config.context_tokens,
        }
    }

    /// `LLM_CONTEXT_TOKENS`, else the context Ollama runs the model with. None for other backends: their prompts are sent whole.
    pub async fn context_tokens(&self, model: &str) -> Option<usize> {
        if self.context_tokens.is_some() {
            return self.context_tokens;
        }
        let root = self.base_url.strip_suffix("/v1")?;
        // A request without a prompt loads the model with the server's default context, as the chat requests do. `/api/show` only knows the model's maximum.
        let load = self.http.post(format!("{}/api/generate", root)).json(&json!({"model": model}));
        load.send().await.ok()?.error_for_status().ok()?;
        let loaded: Value = match self.http.get(format!("{}/api/ps", root)).send().await {
            Ok(res) => res.json().await.unwrap_or_default(),
            Err(_) => Value::Null,
        };
        let context = loaded_context(&loaded, model);
        if context.is_none() {
            slog_scope::warn!("Ollama does not report the context of {}, documents are sent whole; set LLM_CONTEXT_TOKENS", model);
        }
        context
    }

    /// Whether the backend answers a tiny request. If not, a failed document is not the document's fault.
    pub async fn works(&self, model: &str) -> bool {
        generate_response(self, model, "Answer with the word OK.".to_string()).await.is_ok()
    }

    /// Whether the document caused the error, not the configuration or an outage.
    pub async fn blames_document(&self, model: &str, error: &LlmError) -> bool {
        error.document_suspect && self.works(model).await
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

fn bare(id: &str) -> &str {
    id.trim_end_matches(":latest")
}

fn loaded_context(body: &Value, model: &str) -> Option<usize> {
    let loaded = body["models"].as_array()?.iter().find(|m| m["name"].as_str().map(bare) == Some(bare(model)))?;
    loaded["context_length"].as_u64().filter(|&n| n > 0).map(|n| n as usize)
}

pub fn check_model(body: &Value, model: &str) -> Result<(), String> {
    let Some(list) = body["data"].as_array() else {
        return Err(format!("LLM backend returned no model list: {}", body));
    };
    let ids: Vec<&str> = list.iter().filter_map(|m| m["id"].as_str()).collect();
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

pub async fn generate_response(llm: &LlmClient, model: &str, prompt: String) -> Result<String, LlmError> {
    let res = llm.http.post(&llm.url).json(&request_body(model, &prompt, llm.zdr, llm.reasoning_effort.as_deref())).send().await
        .map_err(LlmError::connection)?;
    let status = res.status();
    let text = res.text().await.map_err(LlmError::connection)?;
    if !status.is_success() {
        return Err(LlmError::status(status.as_u16(), format!("LLM request failed with {}: {}", status, text)));
    }
    let body: Value = serde_json::from_str(&text).map_err(|e| LlmError::answer(e.to_string(), false))?;
    let content = response_content(&body).map_err(|e| LlmError::answer(e, body.get("error").is_none()))?;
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
    fn context_comes_from_the_setting_or_the_loaded_model() {
        assert_eq!(config(&[("LLM_CONTEXT_TOKENS", " 4096 ")]).unwrap().context_tokens, Some(4096));
        assert_eq!(config(&[("LLM_CONTEXT_TOKENS", "")]).unwrap().context_tokens, None);
        assert!(config(&[("LLM_CONTEXT_TOKENS", "0")]).is_err() && config(&[("LLM_CONTEXT_TOKENS", "32k")]).is_err());
        let body = json!({"models": [{"name": "other:7b", "context_length": 1}, {"name": "m:latest", "context_length": 32768}]});
        assert_eq!(loaded_context(&body, "m"), Some(32768));
        assert_eq!(loaded_context(&body, "x"), None);
        assert_eq!(loaded_context(&json!({"models": [{"name": "m"}]}), "m"), None);
        assert_eq!(loaded_context(&json!({"error": "not found"}), "m"), None);
    }

    #[test]
    fn only_refusals_crashes_and_unusable_answers_point_at_the_document() {
        for (status, suspect) in [(400, true), (413, true), (500, true), (401, false), (402, false), (404, false), (429, false), (502, false), (503, false)] {
            assert_eq!(LlmError::status(status, String::new()).document_suspect, suspect, "{}", status);
        }
        assert!(LlmError::status(400, String::new()).refused() && !LlmError::status(500, String::new()).refused());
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
