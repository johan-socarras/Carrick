//! The Carrick wire protocol: one authenticated control stream, then blobs.
//!
//! A connection on [`ALPN`] starts with the dialing side opening a stream and
//! sending [`Hello`] with a token that proves it holds the transfer key. Only
//! after [`Reply::Welcome`] does the accepting side serve blob requests on the
//! same connection. The control stream stays open for progress and peer lists.

use std::net::SocketAddr;

use anyhow::{bail, ensure, Context, Result};
use iroh::{
    endpoint::{RecvStream, SendStream},
    EndpointAddr, EndpointId,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

pub use crate::net::NetSummary;

/// ALPN of the Carrick protocol.
pub const ALPN: &[u8] = b"carrick/1";

/// Protocol version carried in [`Hello`].
pub const VERSION: u32 = 1;

const MAX_FRAME: usize = 4 * 1024 * 1024;
const TOKEN_CONTEXT: &[u8] = b"carrick/v1/hello";

/// First message of a connection, from the side that dialed.
///
/// Fields are only ever added at the end: a message is read without looking
/// past what the reader knows, so an older Carrick reads a newer message, and
/// a newer one reads an older message through [`read_frame_or_older`].
#[derive(Debug, Serialize, Deserialize)]
pub struct Hello {
    pub version: u32,
    /// [`auth_token`] for this pair of endpoints.
    pub token: [u8; 32],
    /// True if this endpoint also accepts connections from other receivers.
    pub serves: bool,
    /// How the network of the side that dialed looks. Since 0.3.0.
    pub net: Option<NetSummary>,
}

/// Answer to [`Hello`].
#[derive(Debug, Serialize, Deserialize)]
pub enum Reply {
    Welcome(Welcome),
    /// The connection is refused; the text says why.
    Reject(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Welcome {
    /// Root hash of the transfer (a hash sequence: manifest, then files).
    pub root: [u8; 32],
    /// True when the answering side is the original sender.
    pub origin: bool,
    /// Other receivers of this transfer that accept connections.
    pub peers: Vec<Peer>,
    /// How the network of the answering side looks. Since 0.3.0.
    pub net: Option<NetSummary>,
}

/// [`Hello`] as Carrick sent it up to 0.2.x.
#[derive(Debug, Deserialize)]
pub struct HelloV1 {
    version: u32,
    token: [u8; 32],
    serves: bool,
}

impl From<HelloV1> for Hello {
    fn from(old: HelloV1) -> Self {
        Self { version: old.version, token: old.token, serves: old.serves, net: None }
    }
}

/// [`Reply`] as Carrick sent it up to 0.2.x.
#[derive(Debug, Deserialize)]
pub enum ReplyV1 {
    Welcome(WelcomeV1),
    Reject(String),
}

#[derive(Debug, Deserialize)]
pub struct WelcomeV1 {
    root: [u8; 32],
    origin: bool,
    peers: Vec<Peer>,
}

impl From<ReplyV1> for Reply {
    fn from(old: ReplyV1) -> Self {
        match old {
            ReplyV1::Welcome(w) => Reply::Welcome(Welcome { root: w.root, origin: w.origin, peers: w.peers, net: None }),
            ReplyV1::Reject(reason) => Reply::Reject(reason),
        }
    }
}

/// Another receiver of the same transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub id: [u8; 32],
    pub relay: Option<String>,
    pub addrs: Vec<SocketAddr>,
}

impl Peer {
    pub fn from_addr(addr: &EndpointAddr) -> Self {
        Self {
            id: *addr.id.as_bytes(),
            relay: addr.relay_urls().next().map(|u| u.to_string()),
            addrs: addr.ip_addrs().copied().collect(),
        }
    }

    pub fn endpoint_addr(&self) -> Option<EndpointAddr> {
        let id = EndpointId::from_bytes(&self.id).ok()?;
        let mut addr = EndpointAddr::new(id);
        if let Some(relay) = self.relay.as_ref().and_then(|r| r.parse().ok()) {
            addr = addr.with_relay_url(relay);
        }
        for ip in &self.addrs {
            addr = addr.with_ip_addr(*ip);
        }
        Some(addr)
    }
}

/// Messages from the dialing side after the handshake.
#[derive(Debug, Serialize, Deserialize)]
pub enum ClientMsg {
    /// How much of the transfer this receiver holds, in payload bytes.
    Progress { have: u64, total: u64, done: bool },
    /// Where this receiver can be reached by other receivers.
    Reachable(Peer),
    /// The person paused the receive here; it leaves right after and comes
    /// back when resumed. Last, so the variants before keep their numbers:
    /// a sender that does not know it stops reading and sees it leave.
    Paused { have: u64, total: u64 },
}

/// Messages from the accepting side after the handshake.
#[derive(Debug, Serialize, Deserialize)]
pub enum ServerMsg {
    /// The current list of other receivers.
    Peers(Vec<Peer>),
    /// The sender added files: the transfer's root is now this one, whose
    /// list starts with the old list unchanged. Since 0.4.0; last, so the
    /// variants before keep their numbers. A receiver that does not know it
    /// stops reading these messages and finishes what it had.
    Grew { root: [u8; 32] },
}

/// The proof a dialing endpoint presents: a keyed BLAKE3 MAC over both
/// endpoint ids. QUIC already authenticates each id, so the token cannot be
/// replayed from another endpoint.
pub fn auth_token(auth_key: &[u8; 32], client: &EndpointId, server: &EndpointId) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(auth_key);
    hasher.update(TOKEN_CONTEXT);
    hasher.update(client.as_bytes());
    hasher.update(server.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Constant-time check of a presented token.
pub fn token_matches(
    auth_key: &[u8; 32],
    client: &EndpointId,
    server: &EndpointId,
    presented: &[u8; 32],
) -> bool {
    // blake3::Hash compares in constant time.
    blake3::Hash::from(auth_token(auth_key, client, server)) == blake3::Hash::from(*presented)
}

/// Writes one length-prefixed message.
pub async fn write_frame<T: Serialize>(send: &mut SendStream, msg: &T) -> Result<()> {
    let body = postcard::to_stdvec(msg).context("encode message")?;
    ensure!(body.len() <= MAX_FRAME, "message too large");
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    send.write_all(&frame).await.context("write message")?;
    Ok(())
}

/// Reads one length-prefixed message.
pub async fn read_frame<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<T> {
    let body = read_body(recv).await?;
    postcard::from_bytes(&body).context("decode message")
}

/// Reads one message that an older Carrick sends without its last fields:
/// as `T` when it has them, or else as `Old`.
pub async fn read_frame_or_older<T: DeserializeOwned, Old: DeserializeOwned + Into<T>>(recv: &mut RecvStream) -> Result<T> {
    let body = read_body(recv).await?;
    decode_or_older::<T, Old>(&body)
}

fn decode_or_older<T: DeserializeOwned, Old: DeserializeOwned + Into<T>>(body: &[u8]) -> Result<T> {
    match postcard::from_bytes::<T>(body) {
        Ok(msg) => Ok(msg),
        Err(_) => Ok(postcard::from_bytes::<Old>(body).context("decode message")?.into()),
    }
}

async fn read_body(recv: &mut RecvStream) -> Result<Vec<u8>> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await.context("read message length")?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        bail!("peer sent an oversized message ({len} bytes)");
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body).await.context("read message")?;
    Ok(body)
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;

    #[test]
    fn token_is_bound_to_key_and_to_both_endpoints() {
        let a = SecretKey::from_bytes(&[1u8; 32]).public();
        let b = SecretKey::from_bytes(&[2u8; 32]).public();
        let c = SecretKey::from_bytes(&[3u8; 32]).public();
        let key = [9u8; 32];
        let token = auth_token(&key, &a, &b);
        assert!(token_matches(&key, &a, &b, &token));
        // Another key, another client, another server, or swapped roles: no.
        assert!(!token_matches(&[8u8; 32], &a, &b, &token));
        assert!(!token_matches(&key, &c, &b, &token));
        assert!(!token_matches(&key, &a, &c, &token));
        assert!(!token_matches(&key, &b, &a, &token));
    }

    /// Up to 0.2.x these messages had no `net`. Both ways must still work:
    /// a computer may still run 0.1.8.
    #[derive(Serialize)]
    struct OldHello {
        version: u32,
        token: [u8; 32],
        serves: bool,
    }

    #[derive(Serialize)]
    struct OldWelcome {
        root: [u8; 32],
        origin: bool,
        peers: Vec<Peer>,
    }

    #[derive(Serialize)]
    enum OldReply {
        Welcome(OldWelcome),
        #[allow(dead_code)]
        Reject(String),
    }

    #[derive(Deserialize)]
    struct OldHelloRead {
        version: u32,
        token: [u8; 32],
        serves: bool,
    }

    #[test]
    fn older_and_newer_versions_read_each_other() {
        let net = NetSummary { udp: Some(true), exits: vec!["198.51.100.20".parse().unwrap(), "203.0.113.45".parse().unwrap()] };
        let peer = Peer { id: [4u8; 32], relay: None, addrs: vec!["203.0.113.7:5000".parse().unwrap()] };

        // A newer Carrick reads what an older one sends.
        let old = postcard::to_stdvec(&OldHello { version: VERSION, token: [7u8; 32], serves: true }).unwrap();
        let hello = decode_or_older::<Hello, HelloV1>(&old).unwrap();
        assert_eq!((hello.version, hello.token, hello.serves, hello.net), (VERSION, [7u8; 32], true, None));
        let old = postcard::to_stdvec(&OldReply::Welcome(OldWelcome { root: [5u8; 32], origin: true, peers: vec![peer.clone()] })).unwrap();
        let Reply::Welcome(welcome) = decode_or_older::<Reply, ReplyV1>(&old).unwrap() else { panic!("a welcome") };
        assert_eq!((welcome.root, welcome.origin, welcome.peers, welcome.net), ([5u8; 32], true, vec![peer.clone()], None));

        // And its own messages, with what the network looks like.
        let new = postcard::to_stdvec(&Hello { version: VERSION, token: [7u8; 32], serves: false, net: Some(net.clone()) }).unwrap();
        assert_eq!(decode_or_older::<Hello, HelloV1>(&new).unwrap().net, Some(net.clone()));
        let new = postcard::to_stdvec(&Reply::Welcome(Welcome { root: [5u8; 32], origin: true, peers: vec![], net: Some(net.clone()) })).unwrap();
        let Reply::Welcome(welcome) = decode_or_older::<Reply, ReplyV1>(&new).unwrap() else { panic!("a welcome") };
        assert_eq!(welcome.net, Some(net));

        // An older Carrick reads a newer message: it stops at what it knows.
        let read: OldHelloRead = postcard::from_bytes(&postcard::to_stdvec(&Hello {
            version: VERSION,
            token: [7u8; 32],
            serves: true,
            net: Some(NetSummary::default()),
        })
        .unwrap())
        .unwrap();
        assert_eq!((read.version, read.token, read.serves), (VERSION, [7u8; 32], true));
        let reject = postcard::to_stdvec(&Reply::Reject("wrong code".into())).unwrap();
        assert!(matches!(decode_or_older::<Reply, ReplyV1>(&reject).unwrap(), Reply::Reject(r) if r == "wrong code"));
    }
}
