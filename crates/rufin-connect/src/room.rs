//! A room's own endpoint, apart from Connect's: the host accepts members and a guest reaches
//! the host. A member's key is the device's for that room alone, so it stays who it was there
//! while rooms cannot tell it is the same device; the host's is the room's own, so the room is
//! found at one address whichever member hosts it. Nothing names a Connect identity. Frames are
//! small: they come from people outside the profile.
use std::time::Duration;

use anyhow::{Context, Result};
use iroh::{
    Endpoint, EndpointAddr, RelayMode, SecretKey, TransportAddr,
    endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, VarInt, presets},
};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{
    IrohRelay,
    network::{canonical_address, dns_resolver, read_frame, write_frame},
    relay::opened,
};

const ROOM_PROTOCOL: &[u8] = b"rufin/room/1";
/// The most one room message holds: a page of queue entries as text.
const ROOM_FRAME: usize = 256 * 1024;
const REACH: Duration = Duration::from_secs(30);
/// How long a room's connection that carries nothing lasts. Both ends keep it alive every
/// few seconds, so a member that went away is noticed in this time, and a member that
/// lost the room looks for the way back.
const SILENCE_MILLIS: u32 = 15_000;

/// The relays an address names, under the names they are connected through.
fn relays(host: &EndpointAddr) -> Vec<iroh::RelayUrl> {
    (canonical_address(host.clone()).addrs.into_iter())
        .filter_map(|route| match route {
            TransportAddr::Relay(url) => Some(url),
            _ => None,
        })
        .collect()
}

/// The relay a room at `host` is reached through, opened by `token` where it is locked.
pub fn reached_through(host: &EndpointAddr, token: Option<&str>) -> IrohRelay {
    (relays(host).first()).map_or(IrohRelay::Off, |relay| IrohRelay::of(relay, token))
}

/// The id an endpoint under `key` has: a member's, or the room's.
pub fn endpoint_id(key: [u8; 32]) -> String {
    SecretKey::from_bytes(&key).public().to_string()
}

/// Takes the host's incoming connections: the members of its room.
fn accept(endpoint: Endpoint, stop: CancellationToken, members: mpsc::Sender<Link>) {
    tokio::spawn(async move {
        loop {
            let incoming = tokio::select! {
                _ = stop.cancelled() => break,
                incoming = endpoint.accept() => incoming,
            };
            let Some(incoming) = incoming else { break };
            let (members, stop) = (members.clone(), stop.clone());
            tokio::spawn(async move {
                let Ok(connection) = incoming.await else {
                    return;
                };
                let Ok((send, recv)) = connection.accept_bi().await else {
                    return;
                };
                let _ = members.send(link(connection, send, recv, stop)).await;
            });
        }
    });
}

/// The other end of one member's connection. `frames` ends when the connection does.
pub struct Link {
    pub peer: String,
    pub send: mpsc::Sender<Value>,
    pub frames: mpsc::Receiver<Value>,
}

/// A room's endpoint. Dropping it closes the room's connections.
pub struct Room {
    endpoint: Endpoint,
    stop: CancellationToken,
    relay: IrohRelay,
}

impl Drop for Room {
    fn drop(&mut self) {
        self.stop.cancel();
        let endpoint = self.endpoint.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { endpoint.close().await });
        }
    }
}

impl Room {
    /// An endpoint on `mode` under this device's `key` for the room. Only the host's takes
    /// connections, so only it names the room's protocol.
    async fn bind(mode: RelayMode, alpns: Vec<Vec<u8>>, key: [u8; 32]) -> Result<Endpoint> {
        let transport = QuicTransportConfig::builder()
            .max_idle_timeout(Some(VarInt::from_u32(SILENCE_MILLIS).into()))
            .build();
        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::from_bytes(&key))
            .transport_config(transport)
            .relay_mode(mode)
            .alpns(alpns);
        if let Some(resolver) = dns_resolver() {
            builder = builder.dns_resolver(resolver);
        }
        Ok(builder.bind().await?)
    }

    /// Opens a room on `relay` under the room's `key` and yields each member that connects.
    /// `at` keeps the room on the relay an address of it names, so that address still finds
    /// it: otherwise the relay is the nearest one.
    pub async fn host(
        relay: &IrohRelay,
        key: [u8; 32],
        at: Option<&EndpointAddr>,
    ) -> Result<(Self, mpsc::Receiver<Link>)> {
        let kept = at.map(relays).unwrap_or_default();
        let mode = match kept.is_empty() {
            true => relay.mode()?,
            false => opened(kept, relay.token()),
        };
        let endpoint = Self::bind(mode, vec![ROOM_PROTOCOL.to_vec()], key).await?;
        let stop = CancellationToken::new();
        let (members, joined) = mpsc::channel(16);
        accept(endpoint.clone(), stop.clone(), members);
        Ok((
            Self {
                endpoint,
                stop,
                relay: relay.clone(),
            },
            joined,
        ))
    }

    /// The relay this room is reached through: the host's choice, which a guest's invite
    /// named.
    pub fn relay(&self) -> &IrohRelay {
        &self.relay
    }

    /// Where guests reach this room. With a relay the address names only it, so an invite
    /// does not carry the host's own addresses.
    pub async fn address(&self) -> EndpointAddr {
        if self.relay != IrohRelay::Off {
            let _ = tokio::time::timeout(Duration::from_secs(10), self.endpoint.online()).await;
        }
        let mut address = self.endpoint.addr();
        if address
            .addrs
            .iter()
            .any(|route| matches!(route, TransportAddr::Relay(_)))
        {
            address
                .addrs
                .retain(|route| matches!(route, TransportAddr::Relay(_)));
        }
        address
    }

    /// Reaches the room at `host` as `key`, through the relay its address names and `token`
    /// opens: joining a room uses the room's relay, whatever this device's own choice is.
    pub async fn join(
        host: EndpointAddr,
        token: Option<String>,
        key: [u8; 32],
    ) -> Result<(Self, Link)> {
        let room = Self::guest(&host, token, key).await?;
        let link = room.reach_host(host).await?;
        Ok((room, link))
    }

    /// A member's endpoint for the room at `host`, which reaches it later.
    pub async fn guest(host: &EndpointAddr, token: Option<String>, key: [u8; 32]) -> Result<Self> {
        let relays = relays(host);
        let relay = reached_through(host, token.as_deref());
        let mode = if relays.is_empty() {
            RelayMode::Disabled
        } else {
            opened(relays, token)
        };
        Ok(Self {
            endpoint: Self::bind(mode, Vec::new(), key).await?,
            stop: CancellationToken::new(),
            relay,
        })
    }

    /// Connects to the room's host, again after the connection to it ended: the member
    /// stays who it was.
    pub async fn reach_host(&self, host: EndpointAddr) -> Result<Link> {
        let connecting = async {
            let connection = (self.endpoint)
                .connect(canonical_address(host), ROOM_PROTOCOL)
                .await?;
            let (send, recv) = connection.open_bi().await?;
            anyhow::Ok(link(connection, send, recv, self.stop.clone()))
        };
        tokio::time::timeout(REACH, connecting)
            .await
            .context("The room is unreachable")?
    }
}

/// Carries frames both ways on one stream until either side ends it.
fn link(
    connection: Connection,
    mut send: SendStream,
    mut recv: RecvStream,
    stop: CancellationToken,
) -> Link {
    let peer = connection.remote_id().to_string();
    let (outgoing, mut queued) = mpsc::channel::<Value>(64);
    let (incoming, frames) = mpsc::channel::<Value>(64);
    let writing = connection.clone();
    tokio::spawn(async move {
        while let Some(frame) = queued.recv().await {
            if write_frame(&mut send, &frame, ROOM_FRAME).await.is_err() {
                break;
            }
        }
        writing.close(0u32.into(), b"left");
    });
    tokio::spawn(async move {
        loop {
            let frame = tokio::select! {
                _ = stop.cancelled() => break,
                frame = read_frame::<Value>(&mut recv, ROOM_FRAME) => frame,
            };
            let Ok(frame) = frame else { break };
            if incoming.send(frame).await.is_err() {
                break;
            }
        }
        connection.close(0u32.into(), b"left");
    });
    Link {
        peer,
        send: outgoing,
        frames,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh_relay::server::{
        Access, AccessControl, ClientRequest, RelayConfig, Server, ServerConfig,
    };
    use std::{
        net::Ipv4Addr,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    /// A relay that admits only who brings its token, and counts them.
    #[derive(Debug)]
    struct Locked(&'static str, AtomicUsize);

    impl AccessControl for Locked {
        async fn on_connect(&self, request: &ClientRequest) -> Access {
            if request.auth_token().as_deref() == Some(self.0) {
                self.1.fetch_add(1, Ordering::Relaxed);
                Access::Allow
            } else {
                Access::Deny { reason: None }
            }
        }
    }

    #[tokio::test]
    async fn a_locked_relay_admits_the_host_and_the_guest_an_invite_brings() {
        let locked = Arc::new(Locked("friends", AtomicUsize::new(0)));
        let mut relay = RelayConfig::new((Ipv4Addr::LOCALHOST, 0));
        relay.access = locked.clone();
        let mut config = ServerConfig::default();
        config.relay = Some(relay);
        let server = Server::spawn(config).await.unwrap();
        let choice = IrohRelay::Custom {
            url: format!("http://{}/?token=friends", server.http_addr().unwrap()),
        };
        let (room, mut members) = Room::host(&choice, [1; 32], None).await.unwrap();
        let address = room.address().await;
        // The relay let the host in, so the invite names the relay alone.
        assert!(
            (address.addrs.iter()).all(|route| matches!(route, TransportAddr::Relay(_)))
                && !address.addrs.is_empty()
        );
        assert!(
            !address
                .addrs
                .iter()
                .any(|route| format!("{route:?}").contains("friends"))
        );
        let (guest, to_host) = Room::join(address, choice.token(), [2; 32]).await.unwrap();
        assert_eq!(guest.relay().token(), choice.token());
        to_host
            .send
            .send(serde_json::json!({"hello": 1}))
            .await
            .unwrap();
        let mut member = members.recv().await.unwrap();
        assert_eq!(
            member.frames.recv().await.unwrap(),
            serde_json::json!({"hello": 1})
        );
        assert_eq!(locked.1.load(Ordering::Relaxed), 2);
        drop((guest, room));
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_guest_and_the_host_exchange_frames_and_see_each_other_leave() {
        let (room, mut members) = Room::host(&IrohRelay::Off, [1; 32], None).await.unwrap();
        let (guest, mut to_host) = Room::join(room.address().await, None, [2; 32])
            .await
            .unwrap();
        to_host
            .send
            .send(serde_json::json!({"hello": "Robin"}))
            .await
            .unwrap();
        let mut member = members.recv().await.unwrap();
        assert_eq!(
            member.frames.recv().await.unwrap(),
            serde_json::json!({"hello": "Robin"})
        );
        member
            .send
            .send(serde_json::json!({"welcome": 1}))
            .await
            .unwrap();
        assert_eq!(
            to_host.frames.recv().await.unwrap(),
            serde_json::json!({"welcome": 1})
        );
        drop(guest);
        assert!(member.frames.recv().await.is_none());
    }
}
