//! Host-only transport. The loopback fixture never reads a credential.
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::{extract::Json, http::HeaderMap, routing::post, Router};
use hocket_core::{HocketError, LlmClient, Result};
use http_body_util::BodyExt;
use reqwest::{header, Body, Client, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::deepseek::{checked_sum, INPUT};
use super::{Case, Probe, PROVIDER};

const MODEL: &str = "deepseek-flash";
const MAX_BODY: usize = 8192;

pub enum Endpoint {
    Local(SocketAddr),
    #[cfg(feature = "deepseek-live")]
    Live,
}

fn request(input: [u8; 5]) -> Value {
    json!({
        "model": MODEL, "stream": false, "max_tokens": 32,
        "thinking": {"type": "disabled"}, "response_format": {"type": "json_object"},
        "messages": [
            {"role":"system","content":"Sum the integers. Return only json like {\"sum\":7}."},
            {"role":"user","content":json!(input).to_string()}
        ]
    })
}

fn failure(reason: &str) -> HocketError {
    HocketError::Llm(reason.into())
}

#[async_trait]
impl LlmClient for Probe {
    async fn complete(&self, provider: &str, _scheduler_prompt: &str) -> Result<String> {
        assert_eq!(provider, PROVIDER);
        let input = *self.input.get().expect("A1 must succeed first");
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| failure("client setup"))?;
        let post = match self.endpoint {
            Endpoint::Local(addr) => client.post(format!("http://{addr}/chat/completions")),
            #[cfg(feature = "deepseek-live")]
            Endpoint::Live => {
                let key = std::env::var("DEEPSEEK_API_KEY")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| failure("DEEPSEEK_API_KEY unavailable"))?;
                client
                    .post("https://api.deepseek.com/chat/completions")
                    .bearer_auth(key)
            }
        };

        let payload = request(input).to_string();
        let len = payload.len();
        let trace = self.trace.clone();
        // A single frame. This hook runs when the HTTP transport takes the
        // body, after connection acquisition, not when the future is built.
        let body = Body::from(payload).map_frame(move |frame| {
            trace.record("body_poll");
            trace.sending.notify_one();
            frame
        });
        let mut response = post
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, len)
            .body(Body::wrap(body))
            .send()
            .await
            .map_err(|_| failure("transport"))?;
        if response.status() != StatusCode::OK {
            return Err(failure(&format!(
                "provider HTTP {}",
                response.status().as_u16()
            )));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| failure("read"))? {
            if chunk.len() > MAX_BODY - bytes.len() {
                return Err(failure("response too long"));
            }
            bytes.extend_from_slice(&chunk);
        }
        self.trace.record("response_eof");
        decode(&bytes, &input)
    }
}

fn decode(bytes: &[u8], input: &[u8; 5]) -> Result<String> {
    #[derive(Deserialize)]
    struct Completion {
        choices: [Choice; 1],
        usage: Option<Usage>,
        model: String,
    }
    #[derive(Deserialize)]
    struct Choice {
        finish_reason: String,
        message: Message,
    }
    #[derive(Deserialize)]
    struct Message {
        role: String,
        content: String,
    }
    #[derive(Deserialize)]
    struct Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
        prompt_cache_hit_tokens: Option<u64>,
        prompt_cache_miss_tokens: Option<u64>,
    }

    let reply: Completion =
        serde_json::from_slice(bytes).map_err(|_| failure("invalid envelope"))?;
    if let Some(u) = reply.usage {
        let model = match reply.model.as_str() {
            MODEL | "deepseek-v4.1-flash-1214" => &reply.model,
            _ => "unrecognized",
        };
        println!(
            "requested={MODEL} returned={model} input={} output={} cache_hit={:?} cache_miss={:?}",
            u.prompt_tokens,
            u.completion_tokens,
            u.prompt_cache_hit_tokens,
            u.prompt_cache_miss_tokens
        );
    }
    let [choice] = reply.choices;
    if choice.finish_reason != "stop" || choice.message.role != "assistant" {
        return Err(failure("incomplete reply"));
    }
    checked_sum(&choice.message.content, input)
}

pub async fn fixture(case: Case, received: Arc<Notify>, release: Arc<Notify>) -> Endpoint {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/chat/completions",
        post(
            move |headers: HeaderMap, Json(body): Json<Value>| async move {
                assert!(!headers.contains_key(header::AUTHORIZATION));
                assert!(body == request(INPUT));
                assert!(body["messages"][1]["content"] == "[3,1,4,1,5]");
                received.notify_one();
                let content = match case {
                    Case::RateLimited => return (StatusCode::TOO_MANY_REQUESTS, Json(Value::Null)),
                    Case::Oversized => return (StatusCode::OK, Json(json!("x".repeat(MAX_BODY)))),
                    Case::Invalid => r#"{"sum":15}"#,
                    _ => {
                        release.notified().await;
                        r#"{"sum":14}"#
                    }
                };
                (
                    StatusCode::OK,
                    Json(json!({"model":"fixture","choices":[{
                        "finish_reason":"stop", "message":{"role":"assistant","content":content}
                    }]})),
                )
            },
        ),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Endpoint::Local(addr)
}
