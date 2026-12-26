//! Integration-test support crate (helpers live in tests/common).

/// Keep the TLS backend optional even when building other integration tests.
#[cfg(feature = "deepseek-live")]
pub fn tls_connector() -> Result<tokio_native_tls::TlsConnector, &'static str> {
    tokio_native_tls::native_tls::TlsConnector::new()
        .map(tokio_native_tls::TlsConnector::from)
        .map_err(|_| "TLS setup")
}
