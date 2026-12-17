//! Model provider for OpenAI-compatible endpoints (Blablador by default): streaming chat completions with tools.

use crate::llm::{Delta, Message, Provider, Reply, Request, ToolCall, Usage};
use crate::plugin::Plugin;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How long a reply may send nothing at all before its connection counts as dead. Models stream their reasoning,
/// so minutes of silence mean a connection that died without closing (a dropped VPN): it used to take ten minutes
/// to notice. Images and other slow requests that answer in one piece go through `blablador`'s own agent.
pub const SILENCE: Duration = Duration::from_secs(180);

pub struct OpenAi {
    endpoint: String,
    key: String,
    agent: ureq::Agent,
    /// Models that answered 400 or 422 while an effort was attached, and went through without it. Noted
    /// so the wasted round-trip happens once rather than on every request, and so the pages can say the
    /// effort is being ignored instead of showing a level that never leaves the machine.
    no_effort: std::sync::Mutex<std::collections::HashSet<String>>,
    /// The endpoint's model list and when it was read, kept a minute: the context window and the real model behind an
    /// alias both come from it, and both are asked for at the start and at every /model.
    listing: std::sync::Mutex<Option<(std::time::Instant, Value)>>,
}

impl OpenAi {
    /// This model's entry in the endpoint's list, read at most once a minute.
    fn entry(&self, model: &str) -> Option<Value> {
        let mut kept = self.listing.lock().unwrap_or_else(|e| e.into_inner());
        if kept.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(60)) {
            let key = self.live_key().ok()?;
            let response = crate::http::check(self.agent.get(&format!("{}/models", self.endpoint)).header("Authorization", &format!("Bearer {key}")).call()).ok()?;
            *kept = Some((std::time::Instant::now(), crate::http::json(response).ok()?));
        }
        kept.as_ref()?.1["data"].as_array()?.iter().find(|m| m["id"].as_str() == Some(model)).cloned()
    }

    pub fn new(endpoint: &str, key: String, allow_insecure: bool) -> Result<OpenAi, String> {
        let endpoint = endpoint.trim().trim_end_matches('/').to_string();
        let host = endpoint.split("://").nth(1).unwrap_or_default().split(['/', ':']).next().unwrap_or_default();
        let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
        if endpoint.starts_with("http://") && !local && !allow_insecure {
            return Err(format!("{endpoint} is plain http: the key would travel unencrypted. Use https, or set allowInsecureHttp."));
        }
        if !endpoint.starts_with("https://") && !endpoint.starts_with("http://") {
            return Err(format!("{endpoint} is not an http(s) address"));
        }
        let agent = crate::http::agent(Duration::from_secs(20), Some(SILENCE));
        Ok(OpenAi { endpoint, key, agent, no_effort: Default::default(), listing: Default::default() })
    }

    /// The same, giving up after `silence` without a byte instead of `SILENCE` (the tests' short wait).
    pub fn with_silence(mut self, silence: Duration) -> OpenAi {
        self.agent = crate::http::agent(Duration::from_secs(20), Some(silence));
        self
    }

    /// The key to send now: the one saved since this was built wins, so `/login` in the chat takes effect at once.
    fn live_key(&self) -> Result<String, String> {
        let key = crate::secret::api_key().filter(|k| !k.trim().is_empty()).unwrap_or_else(|| self.key.clone());
        if key.trim().is_empty() {
            return Err("No API key. Run `bla login`, or set BLABLADOR_API_KEY.".into());
        }
        Ok(key)
    }

    fn post(&self, path: &str, body: &Value) -> Result<crate::http::Response, String> {
        // The key as it is now, not as it was at startup: a key given by /login in the chat must work at once, and
        // bla can be started with no key at all.
        let key = self.live_key()?;
        match crate::http::check(
            self.agent
                .post(&format!("{}/{path}", self.endpoint))
                .header("Authorization", &format!("Bearer {key}"))
                .header("Content-Type", "application/json")
                .send(body.to_string()),
        ) {
            Ok(r) => {
                // It answered, so any hold other agents were waiting out is over: say so once rather than leave
                // them sitting through the rest of a Retry-After the gateway has stopped enforcing.
                crate::pace::answered(body["model"].as_str().unwrap_or_default());
                Ok(r)
            }
            Err(crate::http::Failure::Status(code, r)) => {
                // Read before the body is consumed: on a 429 this is the only thing the gateway tells us
                // about its limits, since it sends no quota headers at all.
                let retry = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
                let text = crate::http::text(r).unwrap_or_default();
                let message = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v["error"]["message"].as_str().or(v["detail"].as_str()).map(String::from))
                    .unwrap_or_else(|| crate::util::clip(&text, 300).to_string());
                if code == 429 {
                    let model = body["model"].as_str().unwrap_or_default();
                    crate::stats::record_limit(model, retry);
                    // Tell every other agent on this key, so they wait rather than each spending a request to
                    // be refused the same way.
                    crate::pace::refused(model, retry);
                    // Limits are counted per model, so say which one and for how long: the next thing the
                    // user wants to know is whether a smaller model would go through right now.
                    let wait = retry.map(|s| format!(" Try again in {s}s.")).unwrap_or_default();
                    return Err(format!("Rate limit reached for {model}.{wait} ({message})"));
                }
                Err(format!("HTTP {code}: {message}"))
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

/// The OpenAI wire form of the history.
pub fn wire_messages(system: &str, messages: &[Message]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len() + 1);
    if !system.is_empty() {
        out.push(json!({"role": "system", "content": system}));
    }
    for m in messages {
        match m.role.as_str() {
            "assistant" => {
                let mut v = json!({"role": "assistant", "content": if m.content.is_empty() && !m.tool_calls.is_empty() { Value::Null } else { Value::from(m.content.clone()) }});
                if !m.tool_calls.is_empty() {
                    v["tool_calls"] = m
                        .tool_calls
                        .iter()
                        .map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": if c.arguments.is_empty() { "{}" } else { &c.arguments }}}))
                        .collect();
                }
                out.push(v);
            }
            "tool" => out.push(json!({"role": "tool", "tool_call_id": m.tool_call_id, "content": m.content})),
            _ => out.push(json!({"role": m.role, "content": m.content})),
        }
    }
    out
}

/// Request fields for a thinking effort.
fn effort_fields(effort: &str) -> Value {
    match effort {
        "off" => json!({"reasoning_effort": "low", "chat_template_kwargs": {"enable_thinking": false, "thinking": false}}),
        "max" => json!({"reasoning_effort": "high"}),
        other => json!({"reasoning_effort": other}),
    }
}

/// Folds one streamed chunk into the reply; returns text and thinking to show.
pub struct StreamState {
    pub content: String,
    pub reasoning: String,
    pub calls: Vec<ToolCall>,
    pub finish: String,
    pub usage: Option<Usage>,
}

impl StreamState {
    pub fn new() -> StreamState {
        StreamState { content: String::new(), reasoning: String::new(), calls: Vec::new(), finish: String::new(), usage: None }
    }

    pub fn feed(&mut self, chunk: &Value, on: &mut dyn FnMut(Delta)) {
        if let Some(u) = chunk.get("usage").filter(|u| u.is_object()) {
            self.usage = Some(Usage { input: u["prompt_tokens"].as_u64().unwrap_or(0), output: u["completion_tokens"].as_u64().unwrap_or(0) });
        }
        let Some(choice) = chunk["choices"].get(0) else { return };
        if let Some(f) = choice["finish_reason"].as_str() {
            self.finish = f.into();
        }
        let delta = &choice["delta"];
        for key in ["reasoning_content", "reasoning"] {
            if let Some(t) = delta[key].as_str().filter(|t| !t.is_empty()) {
                self.reasoning.push_str(t);
                on(Delta::Thinking(t));
            }
        }
        if let Some(t) = delta["content"].as_str().filter(|t| !t.is_empty()) {
            self.content.push_str(t);
            on(Delta::Text(t));
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for (n, c) in calls.iter().enumerate() {
                let index = c["index"].as_u64().map(|i| i as usize).unwrap_or(n);
                // A broken or hostile server can't make us allocate without end.
                if index > self.calls.len() + 64 {
                    continue;
                }
                while self.calls.len() <= index {
                    self.calls.push(ToolCall::default());
                }
                let call = &mut self.calls[index];
                if let Some(id) = c["id"].as_str().filter(|s| !s.is_empty()) {
                    call.id = id.into();
                }
                if let Some(name) = c["function"]["name"].as_str() {
                    call.name.push_str(name);
                }
                if let Some(args) = c["function"]["arguments"].as_str() {
                    call.arguments.push_str(args);
                }
            }
        }
    }

    pub fn into_reply(mut self) -> Reply {
        self.calls.retain(|c| !c.name.is_empty());
        for (n, c) in self.calls.iter_mut().enumerate() {
            if c.id.is_empty() {
                c.id = format!("call_{n}_{}", crate::util::random_hex(8));
            }
        }
        Reply {
            message: Message { role: "assistant".into(), content: self.content, tool_calls: self.calls, tool_call_id: None, reasoning: self.reasoning },
            usage: self.usage,
            finish: self.finish,
        }
    }
}

impl Provider for OpenAi {
    fn ignores_effort(&self, model: &str) -> bool {
        self.no_effort.lock().unwrap().contains(model)
    }

    fn name(&self) -> &str {
        "openai"
    }

    fn stream(&self, request: &Request, on: &mut dyn FnMut(Delta), cancel: &AtomicBool) -> Result<Reply, String> {
        let mut body = json!({
            "model": request.model,
            "messages": wire_messages(request.system, request.messages),
            "stream": true,
            "stream_options": {"include_usage": true},
        });
        if !request.tools.is_empty() {
            body["tools"] = Value::from(request.tools.to_vec());
        }
        // A model already known not to take an effort is not asked twice: the first refusal was enough.
        let sent_effort = request.effort.filter(|_| !self.ignores_effort(request.model));
        if let Some(effort) = sent_effort {
            if let (Some(b), Value::Object(extra)) = (body.as_object_mut(), effort_fields(effort)) {
                b.extend(extra);
            }
        }
        // Servers that don't know an optional field answer 400; ask again without them.
        let response = match self.post("chat/completions", &body) {
            Err(e) if e.starts_with("HTTP 400") || e.starts_with("HTTP 422") => {
                let had_effort = body.as_object().is_some_and(|b| b.contains_key("reasoning_effort"));
                if let Some(b) = body.as_object_mut() {
                    for key in ["reasoning_effort", "chat_template_kwargs"] {
                        b.remove(key);
                    }
                }
                // Drop the effort alone first. Taking stream_options with it would cost the usage report,
                // and with it the only exact token count there is.
                match (had_effort, self.post("chat/completions", &body)) {
                    (true, Ok(r)) => {
                        self.no_effort.lock().unwrap().insert(request.model.to_string());
                        r
                    }
                    (_, Ok(r)) => r,
                    (_, Err(_)) => {
                        if let Some(b) = body.as_object_mut() {
                            b.remove("stream_options");
                        }
                        self.post("chat/completions", &body)?
                    }
                }
            }
            other => other?,
        };
        let mut state = StreamState::new();
        let reader = BufReader::new(crate::http::reader(response));
        for line in reader.lines() {
            if cancel.load(Ordering::Relaxed) {
                state.finish = "cancelled".into();
                state.calls.clear();
                break;
            }
            let line = line.map_err(|e| format!("the connection broke: {e}"))?;
            let Some(data) = line.strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                break;
            }
            if let Ok(chunk) = serde_json::from_str::<Value>(data) {
                if let Some(message) = chunk["error"]["message"].as_str() {
                    return Err(message.to_string());
                }
                state.feed(&chunk, on);
            }
        }
        Ok(state.into_reply())
    }

    fn models(&self) -> Result<Vec<String>, String> {
        let key = self.live_key()?;
        let response = self
            .agent
            .get(&format!("{}/models", self.endpoint))
            .header("Authorization", &format!("Bearer {key}"))
            .call();
        let response = crate::http::check(response).map_err(|e| e.to_string())?;
        let v: Value = crate::http::json(response)?;
        let mut ids: Vec<String> = v["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect();
        ids.sort();
        Ok(ids)
    }

    fn models_with_context(&self) -> Result<Vec<(String, Option<u64>)>, String> {
        let key = self.live_key()?;
        let response = self
            .agent
            .get(&format!("{}/models", self.endpoint))
            .header("Authorization", &format!("Bearer {key}"))
            .call();
        let response = crate::http::check(response).map_err(|e| e.to_string())?;
        let v: Value = crate::http::json(response)?;
        let mut list: Vec<(String, Option<u64>)> = v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str().map(|id| (id.to_string(), crate::context::from_entry(m))))
            .collect();
        list.sort();
        Ok(list)
    }

    fn context_length(&self, model: &str) -> Option<u64> {
        crate::context::from_entry(&self.entry(model)?)
    }

    /// What `/models` says is behind this name: Blablador's aliases and long names have a `root`, the model itself
    /// (`alias-fast` is `openai/gpt-oss-120b`).
    fn model_root(&self, model: &str) -> Option<String> {
        let root = self.entry(model)?["root"].as_str()?.trim().to_string();
        // Some roots are where the weights sit on the server (/p/scratch/…/DeepSeek-V4.1-Flash-1214): the model is the
        // last part, and the server's paths are not the model's business.
        let root = if root.starts_with('/') { root.rsplit('/').find(|p| !p.is_empty()).unwrap_or_default().to_string() } else { root };
        (!root.is_empty() && root != model).then_some(root)
    }
}

pub struct OpenAiPlugin {
    provider: Arc<OpenAi>,
}

impl OpenAiPlugin {
    pub fn new(provider: OpenAi) -> OpenAiPlugin {
        OpenAiPlugin { provider: Arc::new(provider) }
    }
}

impl Plugin for OpenAiPlugin {
    fn name(&self) -> &str {
        "openai"
    }
    fn description(&self) -> &str {
        "Model provider for OpenAI-compatible endpoints (Blablador)"
    }
    fn providers(&self) -> Vec<Arc<dyn Provider>> {
        vec![self.provider.clone()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_streamed_tool_calls() {
        let mut state = StreamState::new();
        let mut shown = String::new();
        let chunks = [
            json!({"choices": [{"delta": {"reasoning_content": "hmm"}}]}),
            json!({"choices": [{"delta": {"content": "Looking"}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "read", "arguments": "{\"pa"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "th\":\"x\"}"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 1, "function": {"name": "bash", "arguments": "{}"}}]}, "finish_reason": "tool_calls"}]}),
            json!({"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 5}}),
        ];
        for c in &chunks {
            state.feed(c, &mut |d| {
                if let Delta::Text(t) = d {
                    shown.push_str(t)
                }
            });
        }
        let reply = state.into_reply();
        assert_eq!(shown, "Looking");
        assert_eq!(reply.message.reasoning, "hmm");
        assert_eq!(reply.message.tool_calls[0], ToolCall { id: "a".into(), name: "read".into(), arguments: "{\"path\":\"x\"}".into() });
        assert_eq!(reply.message.tool_calls[1].name, "bash");
        assert!(!reply.message.tool_calls[1].id.is_empty());
        assert_eq!(reply.finish, "tool_calls");
        assert_eq!(reply.usage, Some(Usage { input: 10, output: 5 }));
    }

    #[test]
    fn wire_form() {
        let messages = vec![
            Message::user("hi"),
            Message { role: "assistant".into(), tool_calls: vec![ToolCall { id: "1".into(), name: "read".into(), arguments: String::new() }], reasoning: "secret".into(), ..Default::default() },
            Message::tool("1", "file"),
        ];
        let wire = wire_messages("sys", &messages);
        assert_eq!(wire[0], json!({"role": "system", "content": "sys"}));
        assert_eq!(wire[2]["content"], Value::Null);
        assert_eq!(wire[2]["tool_calls"][0]["function"]["arguments"], "{}");
        assert!(wire[2].get("reasoning").is_none());
        assert_eq!(wire[3], json!({"role": "tool", "tool_call_id": "1", "content": "file"}));
    }

    #[test]
    fn refuses_plain_http_elsewhere() {
        assert!(OpenAi::new("http://example.com/v1", "k".into(), false).is_err());
        assert!(OpenAi::new("http://localhost:8000/v1", "k".into(), false).is_ok());
        assert!(OpenAi::new("https://api.blablador.fz-juelich.de/v1/", "k".into(), false).is_ok());
        assert!(OpenAi::new("file:///etc/passwd", "k".into(), true).is_err());
    }

    #[test]
    fn a_silent_reply_counts_as_a_dead_connection() {
        // A server that starts the reply, streams one bit of reasoning, then says nothing: a connection that died.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0u8; 65536];
            let _ = socket.read(&mut buf);
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n");
            let _ = socket.write_all(b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Reading\"}}]}\n\n");
            let _ = socket.flush();
            // Held open, silent, far longer than the test waits: only the silence limit can end the reply.
            std::thread::sleep(Duration::from_secs(60));
        });
        let provider = OpenAi::new(&address, "k".into(), false).unwrap().with_silence(Duration::from_millis(500));
        fn request_owned() -> Request<'static> {
            Request { model: "m", system: "", messages: &[], tools: &[], effort: None }
        }
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(provider.stream(&request_owned(), &mut |_| {}, &AtomicBool::new(false)).map(|_| ()));
        });
        let answer = finished.recv_timeout(Duration::from_secs(45)).expect("still waiting on a silent connection");
        let Err(error) = answer else { panic!("a silent reply was taken as finished") };
        // The audit then waits for the network and tries again instead of setting the model aside.
        assert!(blablador_models::audit::is_network_error(&error), "{error}");
    }
}

