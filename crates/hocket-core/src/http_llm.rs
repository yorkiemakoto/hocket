//! Skeleton of a real HTTP LLM client.
//!
//! Enabled by the http-llm feature. The MVP intentionally sends no request: it
//! only fixes the shape a real client has to implement, so the scheduler, the
//! quota manager and the suspend window can be wired against it later. Tests
//! never call it.

use async_trait::async_trait;

use crate::error::{HocketError, Result};
use crate::llm::LlmClient;

/// Configuration a real client needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpLlmConfig {
    /// Base URL of the provider API.
    pub base_url: String,
    /// Environment variable holding the API key.
    pub api_key_env: String,
    /// Model identifier sent with each request.
    pub model: String,
}

/// Placeholder client: holds configuration, performs no I/O.
#[derive(Debug, Clone)]
pub struct HttpLlmClient {
    config: HttpLlmConfig,
}

impl HttpLlmClient {
    /// Build a skeleton client.
    pub fn new(config: HttpLlmConfig) -> Self {
        Self { config }
    }

    /// The configuration this client was built with.
    pub fn config(&self) -> &HttpLlmConfig {
        &self.config
    }
}

#[async_trait]
impl LlmClient for HttpLlmClient {
    async fn complete(&self, provider: &str, _prompt: &str) -> Result<String> {
        Err(HocketError::Unsupported(format!(
            "http-llm is a skeleton: no request is sent to {provider} ({})",
            self.config.base_url
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn skeleton_refuses_to_call() {
        let client = HttpLlmClient::new(HttpLlmConfig {
            base_url: "https://example.invalid/v1".into(),
            api_key_env: "HOCKET_LLM_KEY".into(),
            model: "placeholder".into(),
        });
        let err = client.complete("mock", "hi").await.expect_err("skeleton");
        assert!(matches!(err, HocketError::Unsupported(_)));
        assert_eq!(client.config().model, "placeholder");
    }
}
