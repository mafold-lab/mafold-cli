//! Runtime #5: OpenAI's own Responses API (`POST {base}/responses`) on an
//! OpenAI Platform API key — a Cloud agent or a computer's Mafold Harness
//! paid with its owner's own key.
//!
//! Why not runtime #1 (`/chat/completions`) like every other OpenAI-format
//! key: OpenAI's newer models refuse function tools there unless thinking is
//! off, and some refuse them outright (harry 11-28/29: gpt-6.2-sol answered
//! only at `reasoning_effort: "none"`; gpt-6.2-astra refused even that —
//! "To use function tools, use /v1/responses"). A harness turn always has
//! tools, so on OpenAI's own endpoint the Responses API is the one that
//! answers, with thinking on.
//!
//! The wire is Codex's (`crate::codex`): the same request built from the
//! kernel's chat transcript, the same SSE read. What differs is only the
//! door — a bearer API key instead of a ChatGPT login — and what a key's
//! 400 can be about.

use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use serde_json::{json, Value};

use crate::codex::{build_request_from_chat, read_stream};
use crate::runtime::{effort_for, quota_signal, retrying, send_once_more, transport_error, Attempt, ChatEvent, ModelRuntime, NO_OWN_SEARCH};

/// Whether `base_url` is OpenAI's own API — the endpoint that speaks the
/// Responses API, as opposed to the many that only copy `/chat/completions`.
pub fn speaks_responses(base_url: &str) -> bool {
    reqwest::Url::parse(base_url.trim()).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).as_deref() == Some("api.openai.com")
}

/// Runtime #5 — see the module docs. `Clone` for [`retrying`], like the others.
#[derive(Clone)]
pub struct OpenAiResponsesRuntime {
    api_key: String,
    http: reqwest::Client,
    base_url: String,
    model: String,
    reasoning_effort: Option<String>,
    max_output_tokens: Option<u32>,
    /// The prompt cache's key — the conversation, when the host knows it.
    cache_key: Option<String>,
    /// OpenAI's own web search goes with the turn's tools: searching on this
    /// key's bill, not on a wallet.
    web_search: bool,
}

impl OpenAiResponsesRuntime {
    pub fn new(api_key: String, base_url: String, model: String) -> Self {
        Self {
            api_key,
            // No client timeout, for runtime #1's reason: a long generation
            // is not a hang.
            http: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            model,
            reasoning_effort: None,
            max_output_tokens: None,
            cache_key: None,
            web_search: false,
        }
    }

    /// Send through this client instead of a plain one — mafold-api's guard
    /// for an endpoint its owner typed. Give it no timeout, for `new`'s reason.
    pub fn with_http(mut self, http: reqwest::Client) -> Self {
        self.http = http;
        self
    }

    pub fn with_reasoning_effort(mut self, effort: Option<String>) -> Self {
        self.reasoning_effort = effort.map(|e| e.trim().to_string()).filter(|e| !e.is_empty());
        self
    }

    /// The output cap per step (`max_output_tokens`). A value the model
    /// refuses (400) is dropped and the step asked again on its default.
    pub fn with_max_tokens(mut self, n: Option<u32>) -> Self {
        self.max_output_tokens = n.filter(|n| *n > 0);
        self
    }

    /// Key the prompt cache by this (the conversation's session).
    pub fn with_cache_key(mut self, key: Option<String>) -> Self {
        self.cache_key = key.filter(|k| !k.is_empty());
        self
    }

    /// Offer OpenAI's own web search (`{"type":"web_search"}`) alongside the
    /// turn's tools.
    pub fn with_web_search(mut self, on: bool) -> Self {
        self.web_search = on;
        self
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// One request body: the shared translation, and the thinking asked for —
    /// its summary streamed back, at the effort picked when one was.
    fn body(&self, messages: &[Value], tools: Option<&Value>, model: &str) -> Value {
        let mut body = build_request_from_chat(model, messages, tools);
        if self.web_search {
            if let Some(tools) = body["tools"].as_array_mut() {
                tools.push(json!({ "type": "web_search" }));
            }
        }
        // A step with no tools says nothing about them: OpenAI refuses a
        // `tool_choice` without `tools` to choose from.
        if body["tools"].as_array().is_some_and(Vec::is_empty) {
            if let Some(o) = body.as_object_mut() {
                for k in ["tools", "tool_choice", "parallel_tool_calls"] {
                    o.remove(k);
                }
            }
        }
        let mut reasoning = json!({ "summary": "auto" });
        if let Some(e) = effort_for(self.reasoning_effort.as_deref(), model) {
            reasoning["effort"] = json!(e);
        }
        body["reasoning"] = reasoning;
        if let Some(n) = self.max_output_tokens {
            body["max_output_tokens"] = json!(n);
        }
        if let Some(k) = &self.cache_key {
            body["prompt_cache_key"] = json!(k);
        }
        body
    }
}

#[async_trait]
impl ModelRuntime for OpenAiResponsesRuntime {
    fn label(&self) -> &'static str {
        "openai"
    }

    fn configured_model(&self) -> Option<&str> {
        Some(&self.model)
    }

    fn turn_model(&self, model_override: Option<&str>) -> Option<String> {
        Some(model_override.unwrap_or(&self.model).to_string())
    }

    fn step(&self, messages: Vec<Value>, tools: Option<Value>, _want_usage: bool, model: Option<String>) -> BoxStream<'static, ChatEvent> {
        // Usage always comes, on `response.completed`.
        let runtime = self.clone();
        retrying(move || runtime.attempt(&messages, tools.as_ref(), model.clone()))
    }
}

/// What a 400 asks to take out of the request, nicest part first: the
/// thinking's summary (an organization OpenAI hasn't verified can't have
/// one), the thinking itself (a model that takes no effort, or not this
/// one), the output cap, its own web search (a model that takes none).
/// `None`: nothing optional is to blame, and the
/// refusal is the step's answer.
fn optional_to_drop(body: &Value, refused: &str) -> Option<&'static str> {
    let v: Value = serde_json::from_str(refused).unwrap_or(Value::Null);
    let param = v["error"]["param"].as_str().unwrap_or("").to_ascii_lowercase();
    let said = v["error"]["message"].as_str().unwrap_or(refused).to_ascii_lowercase();
    let has = |p: &str| body.pointer(p).is_some();
    let names = |field: &str| param == field || (param.is_empty() && said.contains(field));
    if has("/reasoning/summary") && (param == "reasoning.summary" || (param.is_empty() && said.contains("summar"))) {
        Some("summary")
    } else if has("/reasoning") && (param.starts_with("reasoning") || names("reasoning") || (param.is_empty() && said.contains("effort"))) {
        Some("reasoning")
    } else if has("/max_output_tokens") && names("max_output_tokens") {
        Some("max_output_tokens")
    } else if said.contains("web_search") && body["tools"].as_array().is_some_and(|t| t.iter().any(|t| t["type"] == "web_search")) {
        Some("web_search")
    } else {
        None
    }
}

/// Take OpenAI's own web search out of the request, and tell the model, which
/// would otherwise answer from memory as if it had looked.
fn drop_web_search(body: &mut Value) {
    let none_left = body["tools"].as_array_mut().is_some_and(|tools| {
        tools.retain(|t| t["type"] != "web_search");
        tools.is_empty()
    });
    if none_left {
        if let Some(o) = body.as_object_mut() {
            for k in ["tools", "tool_choice", "parallel_tool_calls"] {
                o.remove(k);
            }
        }
    }
    let said = body["instructions"].as_str().unwrap_or("").trim_end().to_string();
    body["instructions"] = json!(format!("{said}\n\n{NO_OWN_SEARCH}").trim_start());
}

impl OpenAiResponsesRuntime {
    /// One POST and the read of its stream. A 400 naming an optional part of
    /// the request ([`optional_to_drop`]) asks again without it, one part at
    /// a time; a stream that ended before `response.completed` BROKE, and the
    /// step is asked again from the top ([`retrying`]).
    fn attempt(&self, messages: &[Value], tools: Option<&Value>, model: Option<String>) -> BoxStream<'static, Attempt> {
        let model = model.unwrap_or_else(|| self.model.clone());
        let mut body = self.body(messages, tools, &model);
        let (http, key) = (self.http.clone(), self.api_key.clone());
        let url = format!("{}/responses", self.base_url);
        let label = self.label();

        Box::pin(async_stream::stream! {
            let resp = loop {
                let resp = match send_once_more(|| http.post(&url).bearer_auth(&key).json(&body)).await {
                    Ok(r) => r,
                    Err(e) => { yield Attempt::Event(ChatEvent::Failed(format!("{label}: {}", transport_error(e)))); return; }
                };
                if resp.status() != reqwest::StatusCode::BAD_REQUEST {
                    break resp;
                }
                let st = resp.status();
                let t = resp.text().await.unwrap_or_default();
                match optional_to_drop(&body, &t) {
                    Some("summary") => {
                        tracing::warn!("harness: openai 400 on the thinking summary — asking again without it");
                        if let Some(r) = body["reasoning"].as_object_mut() { r.remove("summary"); }
                    }
                    Some("web_search") => {
                        tracing::warn!("harness: openai 400 on its web search — asking again without it");
                        drop_web_search(&mut body);
                    }
                    Some(field) => {
                        tracing::warn!("harness: openai 400 on {field} — asking again without it");
                        if let Some(o) = body.as_object_mut() { o.remove(field); }
                    }
                    None => { yield Attempt::Event(ChatEvent::Failed(format!("{label} {st}: {t}"))); return; }
                }
            };
            if !resp.status().is_success() {
                let st = resp.status();
                let retry_after = resp.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).map(str::to_string);
                let t = resp.text().await.unwrap_or_default();
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
                if let Some((kind, resets_at)) = quota_signal(st.as_u16(), retry_after.as_deref(), &t, now) {
                    yield Attempt::Event(ChatEvent::QuotaExhausted { kind, resets_at, detail: format!("{label} {st}: {t}") });
                    return;
                }
                yield Attempt::Event(ChatEvent::Failed(format!("{label} {st}: {t}")));
                return;
            }
            let mut read = read_stream(resp, label, model);
            while let Some(a) = StreamExt::next(&mut read).await {
                yield a;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn only_openai_s_own_api_speaks_responses() {
        assert!(speaks_responses("https://api.openai.com/v1"));
        assert!(speaks_responses("https://API.openai.com/v1/"));
        for other in ["https://api.deepseek.com/v1", "https://openrouter.ai/api/v1", "https://api.openai.com.evil.example/v1", "not a url", ""] {
            assert!(!speaks_responses(other), "{other}");
        }
    }

    /// A fake `/v1/responses`: each request's body is kept, and `answer`
    /// says what it replies — `(status, body)`. Every request must carry the
    /// key as a bearer.
    async fn upstream(answer: impl Fn(&Value) -> (u16, String) + Send + Sync + 'static) -> (String, Arc<Mutex<Vec<Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let mut req = Vec::new();
                let mut buf = vec![0u8; 64 * 1024];
                let (head, body) = loop {
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let len = head
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                            .unwrap_or(0);
                        if body.len() >= len {
                            break (head.to_string(), body.to_string());
                        }
                    }
                };
                assert!(head.starts_with("POST /v1/responses "), "{head}");
                assert!(head.to_ascii_lowercase().contains("authorization: bearer sk-test"), "{head}");
                let body: Value = serde_json::from_str(&body).unwrap();
                let (st, text) = answer(&body);
                kept.lock().unwrap().push(body);
                let kind = if st == 200 { "text/event-stream" } else { "application/json" };
                let reply = format!("HTTP/1.1 {st} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
                let _ = sock.write_all(reply.as_bytes()).await;
            }
        });
        (base, seen)
    }

    fn sse(lines: &[&str]) -> String {
        lines.iter().map(|l| format!("data: {l}\n\n")).collect()
    }

    fn a_reply() -> String {
        sse(&[
            r#"{"type":"response.reasoning_summary_text.delta","delta":"Thinking it over"}"#,
            r#"{"type":"response.output_text.delta","delta":"Hi "}"#,
            r#"{"type":"response.output_text.delta","delta":"Harry"}"#,
            r#"{"type":"response.output_item.done","item":{"type":"function_call","call_id":"call_1","name":"Bash","arguments":"{\"cmd\":\"ls\"}"}}"#,
            r#"{"type":"response.completed","response":{"model":"gpt-6.2-astra","usage":{"input_tokens":120,"output_tokens":30}}}"#,
        ])
    }

    fn tools() -> Value {
        json!([{ "type": "function", "function": { "name": "Bash", "description": "run", "parameters": { "type": "object" } } }])
    }

    async fn run(rt: OpenAiResponsesRuntime) -> Vec<ChatEvent> {
        let messages = vec![json!({ "role": "system", "content": "be kind" }), json!({ "role": "user", "content": "HI" })];
        rt.step(messages, Some(tools()), true, None).collect().await
    }

    /// harry 11-29: gpt-6.2-astra with tools, on his own OpenAI key. The step
    /// goes to `/v1/responses` with thinking ON and its tools, and comes back
    /// with the words, the thinking, the call and the usage.
    #[tokio::test]
    async fn a_tool_turn_on_an_openai_key_thinks_and_calls() {
        let (base, seen) = upstream(|_| (200, a_reply())).await;
        let rt = OpenAiResponsesRuntime::new("sk-test".into(), base, "gpt-6.2-astra".into()).with_reasoning_effort(Some("high".into()));
        let events = run(rt).await;
        let body = seen.lock().unwrap()[0].clone();
        assert_eq!(body["model"], "gpt-6.2-astra");
        assert_eq!(body["reasoning"]["effort"], "high", "thinking stays on with tools");
        assert_eq!(body["reasoning"]["summary"], "auto");
        assert_eq!(body["tools"][0]["name"], "Bash");
        assert_eq!(body["instructions"], "be kind");
        assert_eq!(body["input"][0]["content"][0]["text"], "HI");
        assert!(body.get("reasoning_effort").is_none() && body.get("messages").is_none(), "no chat-completions fields");
        assert!(events.iter().any(|e| matches!(e, ChatEvent::Thinking(t) if t == "Thinking it over")));
        let done = events.iter().find_map(|e| match e { ChatEvent::Done(m) => Some(m), _ => None }).expect("a finished step");
        assert_eq!(done.content, "Hi Harry");
        assert_eq!((done.calls[0].id.as_str(), done.calls[0].name.as_str(), done.calls[0].arguments.as_str()), ("call_1", "Bash", "{\"cmd\":\"ls\"}"));
        assert_eq!((done.input_tokens, done.tokens), (120, 30));
    }

    /// An organization OpenAI hasn't verified can't have the thinking's
    /// summary: that part goes, the thinking stays.
    #[tokio::test]
    async fn a_refused_summary_keeps_the_thinking() {
        let (base, seen) = upstream(|b| {
            if b.pointer("/reasoning/summary").is_some() {
                (400, r#"{"error":{"message":"Your organization must be verified to generate reasoning summaries.","type":"invalid_request_error","param":"reasoning.summary","code":"unsupported_value"}}"#.into())
            } else {
                (200, a_reply())
            }
        })
        .await;
        let rt = OpenAiResponsesRuntime::new("sk-test".into(), base, "gpt-6.2-astra".into()).with_reasoning_effort(Some("high".into()));
        let events = run(rt).await;
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[1].pointer("/reasoning/summary").is_none());
        assert_eq!(bodies[1]["reasoning"]["effort"], "high");
        assert!(events.iter().any(|e| matches!(e, ChatEvent::Done(_))));
    }

    /// A model that takes no thinking setting still answers, without one.
    #[tokio::test]
    async fn a_model_without_reasoning_is_asked_plainly() {
        let (base, seen) = upstream(|b| {
            if b.get("reasoning").is_some() {
                (400, r#"{"error":{"message":"Unsupported parameter: 'reasoning.effort' is not supported with this model.","type":"invalid_request_error","param":"reasoning.effort","code":"unsupported_parameter"}}"#.into())
            } else {
                (200, a_reply())
            }
        })
        .await;
        let rt = OpenAiResponsesRuntime::new("sk-test".into(), base, "gpt-4.1".into()).with_reasoning_effort(Some("auto".into()));
        let events = run(rt).await;
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[1].get("reasoning").is_none());
        assert!(events.iter().any(|e| matches!(e, ChatEvent::Done(_))));
    }

    /// A 400 about something nothing optional explains is the step's answer,
    /// in OpenAI's own words, asked once.
    #[tokio::test]
    async fn any_other_400_fails_once_with_openai_s_words() {
        let refusal = r#"{"error":{"message":"The model `gpt-nope` does not exist","type":"invalid_request_error","param":"model","code":"model_not_found"}}"#;
        let (base, seen) = upstream(move |_| (400, refusal.into())).await;
        let rt = OpenAiResponsesRuntime::new("sk-test".into(), base, "gpt-nope".into()).with_reasoning_effort(Some("high".into()));
        let events = run(rt).await;
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert!(events.iter().any(|e| matches!(e, ChatEvent::Failed(t) if t.starts_with("openai 400") && t.contains("does not exist"))));
    }

    /// ops 12-23: an OpenAI key searches with OpenAI's own web search, drawn on
    /// the reply as it runs, beside the turn's own tools.
    #[tokio::test]
    async fn the_keys_own_web_search_is_offered_and_drawn() {
        let (base, seen) = upstream(|_| {
            (200, sse(&[
                r#"{"type":"response.output_item.done","item":{"type":"web_search_call","id":"ws_1","status":"completed","action":{"type":"search","queries":["nvda close"]}}}"#,
                r#"{"type":"response.output_text.delta","delta":"138.81"}"#,
                r#"{"type":"response.completed","response":{"model":"gpt-6.3-astra","usage":{"input_tokens":1,"output_tokens":1}}}"#,
            ]))
        })
        .await;
        let events = run(OpenAiResponsesRuntime::new("sk-test".into(), base, "gpt-6.3-astra".into()).with_web_search(true)).await;
        let body = seen.lock().unwrap()[0].clone();
        assert_eq!((&body["tools"][0]["name"], &body["tools"][1]), (&json!("Bash"), &json!({ "type": "web_search" })));
        assert!(events.iter().any(|e| matches!(e, ChatEvent::Ran(mafold_transcript::AgentEvent::ToolCall { name, input, .. }) if name == "WebSearch" && input["query"] == "nvda close")));
        assert!(events.iter().any(|e| matches!(e, ChatEvent::Done(m) if m.content == "138.81")));
    }

    /// A model that takes no web search answers without it, and knows it
    /// couldn't look.
    #[tokio::test]
    async fn a_refused_web_search_is_dropped_and_said() {
        let (base, seen) = upstream(|b| {
            if b["tools"].as_array().unwrap().iter().any(|t| t["type"] == "web_search") {
                (400, r#"{"error":{"message":"Hosted tool 'web_search' is not supported with gpt-x.","type":"invalid_request_error","param":"tools","code":null}}"#.into())
            } else {
                (200, a_reply())
            }
        })
        .await;
        let events = run(OpenAiResponsesRuntime::new("sk-test".into(), base, "gpt-x".into()).with_web_search(true)).await;
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[1]["tools"].as_array().unwrap().len(), 1, "the turn's own tool stays");
        assert_eq!(bodies[1]["instructions"], json!(format!("be kind\n\n{NO_OWN_SEARCH}")));
        assert!(events.iter().any(|e| matches!(e, ChatEvent::Done(_))));
    }

    #[test]
    fn the_output_cap_rides_as_max_output_tokens() {
        let rt = OpenAiResponsesRuntime::new("k".into(), "https://api.openai.com/v1/".into(), "m".into()).with_max_tokens(Some(32_000)).with_cache_key(Some("conv-1".into()));
        let body = rt.body(&[json!({ "role": "user", "content": "x" })], None, "m");
        assert_eq!(body["max_output_tokens"], 32_000);
        assert_eq!(body["prompt_cache_key"], "conv-1");
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("tools").is_none() && body.get("tool_choice").is_none(), "no tools, no tool_choice");
        assert_eq!(rt.base_url, "https://api.openai.com/v1");
    }
}
