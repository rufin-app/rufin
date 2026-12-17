//! The address a request comes from: its connection's, or, from a proxy Rufin is told to trust
//! (`RUFIN_TRUSTED_PROXIES`: addresses and ranges, comma separated), the client the proxy
//! forwards for. Sign-in limits, Quick Connect and the session list count clients by it, so
//! behind a proxy one client's failed sign-ins don't lock the others out.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::{body::Body, extract::State, middleware::Next};
use hyper::{Request, Response};

/// The proxies whose `X-Forwarded-For` is believed.
pub(crate) struct TrustedProxies(Vec<(IpAddr, u8)>);

impl TrustedProxies {
    pub(crate) fn from_env() -> Arc<Self> {
        Arc::new(Self::parse(
            &std::env::var("RUFIN_TRUSTED_PROXIES").unwrap_or_default(),
        ))
    }

    fn parse(list: &str) -> Self {
        Self(
            list.split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .filter_map(|entry| {
                    let (address, bits) = entry.split_once('/').unwrap_or((entry, ""));
                    let address = address.parse::<IpAddr>().ok()?;
                    let most = if address.is_ipv4() { 32 } else { 128 };
                    let bits = if bits.is_empty() {
                        most
                    } else {
                        bits.parse().ok()?
                    };
                    (bits <= most).then_some((address, bits))
                })
                .collect(),
        )
    }

    fn trusts(&self, address: IpAddr) -> bool {
        let address = match address {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(address, IpAddr::V4),
            v4 => v4,
        };
        self.0
            .iter()
            .any(|(network, bits)| match (network, address) {
                (IpAddr::V4(network), IpAddr::V4(address)) => {
                    let mask = u32::MAX.checked_shl(32 - u32::from(*bits)).unwrap_or(0);
                    u32::from(*network) & mask == u32::from(address) & mask
                }
                (IpAddr::V6(network), IpAddr::V6(address)) => {
                    let mask = u128::MAX.checked_shl(128 - u32::from(*bits)).unwrap_or(0);
                    u128::from(*network) & mask == u128::from(address) & mask
                }
                _ => false,
            })
    }

    /// The client behind `peer`: the nearest address `X-Forwarded-For` names that is not a
    /// trusted proxy, when `peer` is one.
    fn client(&self, peer: SocketAddr, forwarded: Option<&str>) -> SocketAddr {
        if !self.trusts(peer.ip()) {
            return peer;
        }
        forwarded
            .into_iter()
            .flat_map(|header| header.rsplit(','))
            .filter_map(|hop| hop.trim().parse::<IpAddr>().ok())
            .find(|hop| !self.trusts(*hop))
            .map_or(peer, |client| SocketAddr::new(client, peer.port()))
    }
}

/// Puts the client's address where the handlers read the peer's.
pub(crate) async fn client_address(
    State(trusted): State<Arc<TrustedProxies>>,
    mut request: Request<Body>,
    next: Next,
) -> Response<Body> {
    if let Some(peer) = request.extensions().get::<SocketAddr>().copied() {
        let forwarded = request
            .headers()
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok());
        let client = trusted.client(peer, forwarded);
        request.extensions_mut().insert(client);
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trusted_proxy_hands_on_the_client_it_forwards_for_and_others_are_themselves() {
        let trusted = TrustedProxies::parse("127.0.0.1, 10.0.0.0/8, ::1");
        let proxy: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let client = |forwarded| trusted.client(proxy, forwarded).ip().to_string();
        // The nearest hop that isn't a proxy Rufin trusts: a client can't name another address
        // for itself in front of what the proxy adds.
        assert_eq!(
            client(Some("203.0.113.9, 198.51.100.4, 10.1.2.3")),
            "198.51.100.4"
        );
        assert_eq!(client(None), "127.0.0.1");
        let stranger: SocketAddr = "192.0.2.7:5000".parse().unwrap();
        assert_eq!(trusted.client(stranger, Some("198.51.100.4")), stranger);
        assert!(TrustedProxies::parse("").0.is_empty());
    }
}
