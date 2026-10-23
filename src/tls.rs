//! The process's TLS crypto provider.

/// Install ring as rustls's process-wide crypto provider, unless one is already installed. Building an
/// application installs it, before anything there opens a connection. HTTP clients and Redis connections,
/// which work without an application, install it too.
pub(crate) fn install_crypto_provider() {
    // Reqwest is built without a provider of its own, which would compile aws-lc's C sources on every cold build.
    // Building any reqwest client without one panics, even for plain HTTP...
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Another thread may install one first, which is just as good...
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}
