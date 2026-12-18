//! The one place dae selects the rustls crypto provider.
//!
//! `reqwest` is built with `rustls-no-provider` (see `Cargo.toml`), so some
//! module must install a process-default provider before the first HTTP client
//! exists, and `fs::ftp` needs one explicitly for its `ClientConfig` builder.
//! The dependency set enables only rustls' `ring` feature; rustls 0.23.48 marks
//! `ring::default_provider()` deprecated because ring has no post-quantum key
//! exchange, but there is no `aws-lc-rs` provider in this build to switch to.
//! Keeping the acknowledgement here means the call sites stay warning-free
//! without each carrying its own `#[allow(deprecated)]`.

use std::sync::Arc;

/// Installs the ring provider as the process default; a later call is a no-op.
pub(crate) fn install_provider() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// The ring provider for builders that take one explicitly.
pub(crate) fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    #[allow(deprecated)]
    Arc::new(rustls::crypto::ring::default_provider())
}
