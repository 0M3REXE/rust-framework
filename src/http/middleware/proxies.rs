//! Trusting proxies: PHP Laravel's `TrustProxies`.

use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use axum::extract::ConnectInfo;
use http::HeaderName;
use ipnet::IpNet;

/// Which proxies' `X-Forwarded-*` headers to believe.
///
/// Behind a load balancer, the client's IP address, scheme and host arrive
/// in `X-Forwarded-For`, `X-Forwarded-Proto` and `X-Forwarded-Host`. Any
/// client can send those headers, so they're only trusted from the
/// configured proxies, and removed from every other request.
///
/// Configure it with [`MiddlewareConfig::trust_proxies`](super::MiddlewareConfig::trust_proxies).
/// It runs first, before any other middleware.
#[derive(Debug, Clone, Default)]
pub struct TrustProxies {
    proxies: Proxies,
}

#[derive(Debug, Clone, Default)]
enum Proxies {
    #[default]
    None,
    All,
    Networks(Vec<IpNet>),
}

/// The client's IP address, as reported by a trusted proxy.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TrustedClient(pub(crate) IpAddr);

const FORWARDED_HEADERS: [&str; 6] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-port",
    "x-forwarded-prefix",
    "x-forwarded-proto",
];

impl TrustProxies {
    /// Trust the given proxies: IP addresses, networks such as `10.0.0.0/8`,
    /// or `*` for any proxy.
    ///
    /// # Panics
    ///
    /// Panics when a proxy isn't an IP address or network.
    #[track_caller]
    pub fn at<I, S>(proxies: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut networks = Vec::new();

        for proxy in proxies {
            let proxy = proxy.as_ref().trim();

            if proxy == "*" {
                return Self { proxies: Proxies::All };
            }

            let Ok(network) = IpNet::from_str(proxy).or_else(|_| IpAddr::from_str(proxy).map(IpNet::from)) else {
                panic!("`{proxy}` isn't an IP address or network, such as `10.0.0.0/8`")
            };
            networks.push(network);
        }

        Self {
            proxies: Proxies::Networks(networks),
        }
    }

    fn trusts(&self, ip: IpAddr) -> bool {
        match &self.proxies {
            Proxies::None => false,
            Proxies::All => true,
            Proxies::Networks(networks) => networks.iter().any(|network| network.contains(&ip)),
        }
    }

    /// Keep the forwarded headers of a trusted proxy, recording the client's
    /// IP address; remove them from anyone else.
    pub(crate) fn apply<B>(&self, request: &mut http::Request<B>) {
        let peer = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip());

        if !peer.is_some_and(|peer| self.trusts(peer)) {
            for header in FORWARDED_HEADERS {
                request.headers_mut().remove(HeaderName::from_static(header));
            }
            return;
        }

        // The client is the last address that isn't a trusted proxy.
        let client = request
            .headers()
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .filter_map(|address| IpAddr::from_str(address.trim()).ok())
            .rev()
            .find(|address| !self.trusts(*address));

        if let Some(client) = client {
            request.extensions_mut().insert(TrustedClient(client));
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;

    use super::*;

    fn request(peer: &str) -> http::Request<Body> {
        let mut request = http::Request::get("/")
            .header("x-forwarded-proto", "https")
            .header("x-forwarded-for", "203.0.113.7, 10.0.0.2")
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(peer.parse().unwrap(), 4000)));
        request
    }

    #[test]
    fn untrusted_peers_lose_their_forwarded_headers() {
        let mut untrusted = request("198.51.100.1");
        TrustProxies::at(["10.0.0.0/8"]).apply(&mut untrusted);

        assert!(untrusted.headers().get("x-forwarded-proto").is_none());
    }

    #[test]
    fn untrusted_peers_dont_report_the_client() {
        let mut untrusted = request("198.51.100.1");
        TrustProxies::at(["10.0.0.0/8"]).apply(&mut untrusted);

        assert!(untrusted.extensions().get::<TrustedClient>().is_none());
    }

    #[test]
    fn nothing_is_trusted_by_default() {
        let mut request = request("10.0.0.1");
        TrustProxies::default().apply(&mut request);

        assert!(request.headers().get("x-forwarded-for").is_none());
    }

    #[test]
    fn trusted_peers_report_the_client() {
        let mut trusted = request("10.0.0.1");
        TrustProxies::at(["10.0.0.0/8"]).apply(&mut trusted);

        assert_eq!(trusted.headers()["x-forwarded-proto"], "https");
        assert_eq!(
            trusted.extensions().get::<TrustedClient>().unwrap().0.to_string(),
            "203.0.113.7"
        );
    }

    #[test]
    #[should_panic(expected = "isn't an IP address or network")]
    fn invalid_proxies_are_rejected() {
        let _ = TrustProxies::at(["not-an-ip"]);
    }
}
