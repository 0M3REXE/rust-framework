//! The process's TLS crypto provider.

/// Install ring as rustls's process-wide crypto provider, unless one is already installed. Call it before
/// building anything that opens TLS connections: the HTTP client, Inertia's SSR gateway and Redis connections.
pub(crate) fn install_crypto_provider() {
    // Reqwest is built without a provider of its own, which would compile aws-lc's C sources on every cold build...
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Another thread may install one first, which is just as good...
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}
