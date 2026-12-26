//! Shared single-request and paired HTTP client. Only the HTTPS branch reads a key.
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Bytes,
    extract::Json,
    http::{header, HeaderMap, Request, StatusCode},
    routing::post,
    Router,
};
use http_body_util::Full;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{oneshot, watch},
    task::JoinHandle,
    time::timeout,
};

use super::{
    checked_sum,
    limits::{Allowance, Plan, MAX_INPUT, MAX_OUTPUT},
    transport, INPUT,
};

pub const MODEL: &str = "deepseek-flash";
pub type Outcome<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub prompt_cache_hit_tokens: u32,
    pub prompt_cache_miss_tokens: u32,
}

#[derive(Clone, Copy)]
pub enum Edge {
    Flushed,
    Headers(u16),
    Eof,
    Usage(&'static str, Usage),
}

#[derive(Clone)]
enum Target {
    Loopback(SocketAddr),
    #[cfg(feature = "deepseek-live")]
    Official,
}

#[derive(Clone)]
pub struct Provider {
    target: Target,
    allowance: Option<Arc<Allowance>>,
}

fn request(input: [u8; 5]) -> Value {
    json!({
        "model": MODEL, "stream": false, "max_tokens": MAX_OUTPUT,
        "thinking": {"type": "disabled"}, "response_format": {"type": "json_object"},
        "messages": [
            {"role":"system","content":"Sum the integers. Return only json like {\"sum\":7}."},
            {"role":"user","content":json!(input).to_string()}
        ]
    })
}

impl Provider {
    #[cfg(feature = "deepseek-live")]
    pub fn approved(pair: bool) -> Outcome<Self> {
        let plan = Plan::read(pair, |name| {
            std::env::var_os(name).map(|s| s.to_string_lossy().into_owned())
        })?;
        println!("Preflight {plan:?} (nano-CNY)");
        Ok(Self {
            target: Target::Official,
            allowance: Some(Arc::new(Allowance::new(plan))),
        })
    }

    pub fn plan(&self) -> Option<Plan> {
        self.allowance.as_ref().map(|a| a.plan)
    }

    pub fn stop(&self) {
        if let Some(a) = &self.allowance {
            a.stop();
        }
    }

    pub async fn call(&self, input: [u8; 5], notify: impl Fn(Edge) + Sync) -> Outcome<String> {
        if let Some(a) = &self.allowance {
            a.reserve()?;
        }
        let result = timeout(Duration::from_secs(20), self.send(input, &notify))
            .await
            .unwrap_or(Err("provider timeout"))
            .and_then(|bytes| decode(&bytes, &input, self.plan().is_some(), &notify));
        if result.is_err() {
            self.stop();
        }
        result
    }

    async fn send(&self, input: [u8; 5], notify: &(dyn Fn(Edge) + Sync)) -> Outcome<Vec<u8>> {
        let payload = request(input).to_string();
        let len = payload.len();
        let post = Request::post("/chat/completions")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, len)
            .header(header::CONNECTION, "close");
        let body = Full::new(Bytes::from(payload));
        let connect = Duration::from_secs(5);
        match self.target {
            Target::Loopback(addr) => {
                assert!(addr.ip().is_loopback());
                let request = post
                    .header(header::HOST, addr.to_string())
                    .body(body)
                    .unwrap();
                let io = timeout(connect, TcpStream::connect(addr))
                    .await
                    .map_err(|_| "connect timeout")?
                    .map_err(|_| "connect")?;
                transport::exchange(io, request, len, notify).await
            }
            #[cfg(feature = "deepseek-live")]
            Target::Official => {
                const HOST: &str = "api.deepseek.com";
                let allowance = self.allowance.as_ref().ok_or("missing authorization")?;
                let key = std::env::var("DEEPSEEK_API_KEY")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("DEEPSEEK_API_KEY unavailable")?;
                let mut auth = header::HeaderValue::from_str(&format!("Bearer {key}"))
                    .map_err(|_| "invalid credential")?;
                auth.set_sensitive(true);
                let request = post
                    .header(header::HOST, HOST)
                    .header(header::AUTHORIZATION, auth)
                    .body(body)
                    .map_err(|_| "request setup")?;
                let io = timeout(connect, async {
                    let tls = hocket_tests::tls_connector()?;
                    let tcp = TcpStream::connect((HOST, 443))
                        .await
                        .map_err(|_| "connect")?;
                    tls.connect(HOST, tcp).await.map_err(|_| "TLS handshake")
                })
                .await
                .map_err(|_| "connect timeout")??;
                // Another in-flight request may have failed during TLS setup.
                allowance.check()?;
                transport::exchange(io, request, len, notify).await
            }
        }
    }
}

fn decode(bytes: &[u8], input: &[u8; 5], live: bool, notify: &dyn Fn(Edge)) -> Outcome<String> {
    #[derive(Deserialize)]
    struct Completion {
        choices: [Choice; 1],
        usage: Usage,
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

    // Struct deserialization alone also accepts arrays. Validate shape, then
    // decode the original bytes so duplicate known fields still fail.
    let shape: Value = serde_json::from_slice(bytes).map_err(|_| "invalid envelope")?;
    if !shape.is_object()
        || !shape["choices"].is_array()
        || !shape["choices"][0].is_object()
        || !shape["choices"][0]["message"].is_object()
        || !shape["usage"].is_object()
    {
        return Err("invalid envelope");
    }
    let reply: Completion = serde_json::from_slice(bytes).map_err(|_| "invalid envelope")?;
    let model = match (live, reply.model.as_str()) {
        (false, "fixture") => "fixture",
        (true, MODEL) => MODEL,
        (true, "deepseek-v4.1-flash-1214") => "deepseek-v4.1-flash-1214",
        _ => return Err("unrecognized model"),
    };
    let u = reply.usage;
    if !(1..=MAX_INPUT).contains(&u.prompt_tokens)
        || !(1..=MAX_OUTPUT).contains(&u.completion_tokens)
        || u.prompt_cache_hit_tokens
            .checked_add(u.prompt_cache_miss_tokens)
            != Some(u.prompt_tokens)
    {
        return Err("usage outside reservation");
    }
    notify(Edge::Usage(model, u));
    let [choice] = reply.choices;
    if choice.finish_reason != "stop" || choice.message.role != "assistant" {
        return Err("incomplete reply");
    }
    checked_sum(&choice.message.content, input).map_err(|_| "invalid model answer")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reply {
    Gated,
    Immediate,
    RateLimited,
    Invalid(&'static str),
    MessageArray,
    MissingUsage,
    ExcessUsage,
    Oversized,
}

pub struct Fixture {
    pub client: Provider,
    release: watch::Sender<bool>,
    stop: oneshot::Sender<()>,
    server: JoinHandle<()>,
}

impl Fixture {
    pub async fn start(reply: Reply, received: impl Fn() + Clone + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (release, mut gate) = watch::channel(false);
        let (stop, shutdown) = oneshot::channel();
        let app = Router::new().route("/chat/completions", post(
            move |headers: HeaderMap, Json(body): Json<Value>| async move {
                assert!(!headers.contains_key(header::AUTHORIZATION));
                assert!(body == request(INPUT));
                assert!(body["messages"][1]["content"] == "[3,1,4,1,5]");
                received();
                let content = match reply {
                    Reply::RateLimited => return (StatusCode::TOO_MANY_REQUESTS, Json(Value::Null)),
                    Reply::Oversized => return (StatusCode::OK, Json(json!("x".repeat(8192)))),
                    Reply::Invalid(text) => text,
                    _ => r#"{"sum":14}"#,
                };
                if reply == Reply::Gated {
                    let _ = gate.wait_for(|open| *open).await;
                }
                let mut response = json!({"model":"fixture","choices":[{
                    "finish_reason":"stop", "message":{"role":"assistant","content":content}
                }], "usage":{"prompt_tokens":10,"completion_tokens":5,"prompt_cache_hit_tokens":4,"prompt_cache_miss_tokens":6}});
                match reply {
                    Reply::MessageArray => response["choices"][0]["message"] = json!(["assistant",content]),
                    Reply::MissingUsage => response["usage"] = Value::Null,
                    Reply::ExcessUsage => response["usage"]["completion_tokens"] = json!(MAX_OUTPUT+1),
                    _ => (),
                }
                (StatusCode::OK, Json(response))
            },
        ));
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = shutdown.await;
                })
                .await
                .unwrap()
        });
        Self {
            client: Provider {
                target: Target::Loopback(addr),
                allowance: None,
            },
            release,
            stop,
            server,
        }
    }

    pub fn open(&self) {
        self.release.send_replace(true);
    }

    pub async fn close(self) {
        self.open();
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(5), self.server)
            .await
            .expect("fixture drain")
            .unwrap();
    }
}
