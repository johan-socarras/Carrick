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
/// a newer one reads an older message through [`read_hello`] and [`read_reply`].
#[derive(Debug, Serialize, Deserialize)]
pub struct Hello {
    pub version: u32,
    /// [`auth_token`] for this pair of endpoints.
    pub token: [u8; 32],
    /// True if this endpoint also accepts connections from other receivers.
    pub serves: bool,
    /// How the network of the side that dialed looks. Since 0.3.0.
    pub net: Option<NetSummary>,
    /// The name of the computer that dialed, for the other side's History.
    /// Since 0.4.1.
    pub computer: Option<String>,
    /// It understands [`Reply::Pending`]. Since 1.0.0.
    pub waits: bool,
}

/// Answer to [`Hello`].
#[derive(Debug, Serialize, Deserialize)]
pub enum Reply {
    Welcome(Welcome),
    /// The connection is refused; the text says why.
    Reject(String),
    /// The person who sends is being asked; another [`Reply`] follows, with no
    /// time set. Only said to whoever `waits`. Last, so the others keep their
    /// numbers.
    Pending,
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
    /// The name of the answering computer, for the other side's History.
    /// Since 0.4.1.
    pub computer: Option<String>,
    /// The sender chooses who receives: do not serve this to anyone. Since
    /// 1.0.0.
    pub alone: bool,
}

/// [`Hello`] as Carrick sent it from 0.4.1 to 0.8.1.
#[derive(Debug, Deserialize)]
pub struct HelloV3 {
    version: u32,
    token: [u8; 32],
    serves: bool,
    net: Option<NetSummary>,
    computer: Option<String>,
}

impl From<HelloV3> for Hello {
    fn from(old: HelloV3) -> Self {
        Self { version: old.version, token: old.token, serves: old.serves, net: old.net, computer: old.computer, waits: false }
    }
}

/// [`Reply`] as Carrick sent it from 0.4.1 to 0.8.1.
#[derive(Debug, Deserialize)]
pub enum ReplyV3 {
    Welcome(WelcomeV3),
    Reject(String),
}

#[derive(Debug, Deserialize)]
pub struct WelcomeV3 {
    root: [u8; 32],
    origin: bool,
    peers: Vec<Peer>,
    net: Option<NetSummary>,
    computer: Option<String>,
}

impl From<ReplyV3> for Reply {
    fn from(old: ReplyV3) -> Self {
        match old {
            ReplyV3::Welcome(w) => {
                Reply::Welcome(Welcome { root: w.root, origin: w.origin, peers: w.peers, net: w.net, computer: w.computer, alone: false })
            }
            ReplyV3::Reject(reason) => Reply::Reject(reason),
        }
    }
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
        Self { version: old.version, token: old.token, serves: old.serves, net: None, computer: None, waits: false }
    }
}

/// [`Hello`] as Carrick sent it from 0.3.0 to 0.4.0.
#[derive(Debug, Deserialize)]
pub struct HelloV2 {
    version: u32,
    token: [u8; 32],
    serves: bool,
    net: Option<NetSummary>,
}

impl From<HelloV2> for Hello {
    fn from(old: HelloV2) -> Self {
        Self { version: old.version, token: old.token, serves: old.serves, net: old.net, computer: None, waits: false }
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
            ReplyV1::Welcome(w) => {
                Reply::Welcome(Welcome { root: w.root, origin: w.origin, peers: w.peers, net: None, computer: None, alone: false })
            }
            ReplyV1::Reject(reason) => Reply::Reject(reason),
        }
    }
}

/// [`Reply`] as Carrick sent it from 0.3.0 to 0.4.0.
#[derive(Debug, Deserialize)]
pub enum ReplyV2 {
    Welcome(WelcomeV2),
    Reject(String),
}

#[derive(Debug, Deserialize)]
pub struct WelcomeV2 {
    root: [u8; 32],
    origin: bool,
    peers: Vec<Peer>,
    net: Option<NetSummary>,
}

impl From<ReplyV2> for Reply {
    fn from(old: ReplyV2) -> Self {
        match old {
            ReplyV2::Welcome(w) => {
                Reply::Welcome(Welcome { root: w.root, origin: w.origin, peers: w.peers, net: w.net, computer: None, alone: false })
            }
            ReplyV2::Reject(reason) => Reply::Reject(reason),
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

/// Reads a [`Hello`], also from an older Carrick, which leaves out its last
/// fields.
pub async fn read_hello(recv: &mut RecvStream) -> Result<Hello> {
    decode_or_older::<Hello, HelloV3, HelloV2, HelloV1>(&read_body(recv).await?)
}

/// Reads a [`Reply`], also from an older Carrick.
pub async fn read_reply(recv: &mut RecvStream) -> Result<Reply> {
    decode_or_older::<Reply, ReplyV3, ReplyV2, ReplyV1>(&read_body(recv).await?)
}

/// As `T` when it has every field, or else as each older form, newest first.
fn decode_or_older<T, Last, Mid, Old>(body: &[u8]) -> Result<T>
where
    T: DeserializeOwned,
    Last: DeserializeOwned + Into<T>,
    Mid: DeserializeOwned + Into<T>,
    Old: DeserializeOwned + Into<T>,
{
    if let Ok(msg) = postcard::from_bytes::<T>(body) {
        return Ok(msg);
    }
    if let Ok(msg) = postcard::from_bytes::<Last>(body) {
        return Ok(msg.into());
    }
    if let Ok(msg) = postcard::from_bytes::<Mid>(body) {
        return Ok(msg.into());
    }
    Ok(postcard::from_bytes::<Old>(body).context("decode message")?.into())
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

    /// From 0.3.0 to 0.4.0 they had `net` but no computer name.
    #[derive(Serialize)]
    struct MidHello {
        version: u32,
        token: [u8; 32],
        serves: bool,
        net: Option<NetSummary>,
    }

    #[derive(Serialize)]
    struct MidWelcome {
        root: [u8; 32],
        origin: bool,
        peers: Vec<Peer>,
        net: Option<NetSummary>,
    }

    #[derive(Serialize)]
    enum MidReply {
        Welcome(MidWelcome),
        #[allow(dead_code)]
        Reject(String),
    }

    #[derive(Deserialize)]
    struct MidHelloRead {
        #[allow(dead_code)]
        version: u32,
        #[allow(dead_code)]
        token: [u8; 32],
        #[allow(dead_code)]
        serves: bool,
        net: Option<NetSummary>,
    }

    #[test]
    fn older_and_newer_versions_read_each_other() {
        let net = NetSummary { udp: Some(true), exits: vec!["198.51.100.20".parse().unwrap(), "203.0.113.45".parse().unwrap()], ..Default::default() };
        let peer = Peer { id: [4u8; 32], relay: None, addrs: vec!["203.0.113.7:5000".parse().unwrap()] };

        fn hello(body: &[u8]) -> Hello {
            decode_or_older::<Hello, HelloV3, HelloV2, HelloV1>(body).unwrap()
        }
        fn reply(body: &[u8]) -> Reply {
            decode_or_older::<Reply, ReplyV3, ReplyV2, ReplyV1>(body).unwrap()
        }

        // A newer Carrick reads what one up to 0.2.x sends.
        let old = postcard::to_stdvec(&OldHello { version: VERSION, token: [7u8; 32], serves: true }).unwrap();
        let h = hello(&old);
        assert_eq!((h.version, h.token, h.serves, h.net, h.computer), (VERSION, [7u8; 32], true, None, None));
        let old = postcard::to_stdvec(&OldReply::Welcome(OldWelcome { root: [5u8; 32], origin: true, peers: vec![peer.clone()] })).unwrap();
        let Reply::Welcome(welcome) = reply(&old) else { panic!("a welcome") };
        assert_eq!((welcome.root, welcome.origin, welcome.peers, welcome.net), ([5u8; 32], true, vec![peer.clone()], None));

        // And what one from 0.3.0 to 0.4.0 sends: the network, no computer name.
        let mid = postcard::to_stdvec(&MidHello { version: VERSION, token: [7u8; 32], serves: false, net: Some(net.clone()) }).unwrap();
        let h = hello(&mid);
        assert_eq!((h.net, h.computer), (Some(net.clone()), None));
        let mid = postcard::to_stdvec(&MidReply::Welcome(MidWelcome { root: [5u8; 32], origin: true, peers: vec![], net: Some(net.clone()) })).unwrap();
        let Reply::Welcome(welcome) = reply(&mid) else { panic!("a welcome") };
        assert_eq!((welcome.net, welcome.computer), (Some(net.clone()), None));

        // And its own messages, with the network and the computer's name.
        let new = postcard::to_stdvec(&Hello { version: VERSION, token: [7u8; 32], serves: false, net: Some(net.clone()), computer: Some("OFICINA-PC".into()), waits: true }).unwrap();
        let h = hello(&new);
        assert_eq!((h.net, h.computer.as_deref()), (Some(net.clone()), Some("OFICINA-PC")));
        let new = postcard::to_stdvec(&Reply::Welcome(Welcome { root: [5u8; 32], origin: true, peers: vec![], net: Some(net.clone()), computer: Some("DANY".into()), alone: true })).unwrap();
        let Reply::Welcome(welcome) = reply(&new) else { panic!("a welcome") };
        assert_eq!((welcome.net, welcome.computer.as_deref(), welcome.alone), (Some(net.clone()), Some("DANY"), true));
        assert!(h.waits);

        // What 0.8.1 sends: all but that it can wait, and that nobody else is served.
        let last = postcard::to_stdvec(&(VERSION, [7u8; 32], true, Some(net.clone()), Some("DANY".to_string()))).unwrap();
        let h = hello(&last);
        assert_eq!((h.net, h.computer.as_deref(), h.waits), (Some(net.clone()), Some("DANY"), false));
        let last = postcard::to_stdvec(&(0u8, [5u8; 32], true, vec![peer.clone()], Some(net.clone()), Some("DANY".to_string()))).unwrap();
        let Reply::Welcome(welcome) = reply(&last) else { panic!("a welcome") };
        assert_eq!((welcome.computer.as_deref(), welcome.alone), (Some("DANY"), false));
        assert!(matches!(reply(&postcard::to_stdvec(&Reply::Pending).unwrap()), Reply::Pending));

        // An older Carrick reads a newer message: it stops at what it knows.
        let newest = postcard::to_stdvec(&Hello { version: VERSION, token: [7u8; 32], serves: true, net: Some(net.clone()), computer: Some("DANY".into()), waits: true }).unwrap();
        let read: OldHelloRead = postcard::from_bytes(&newest).unwrap();
        assert_eq!((read.version, read.token, read.serves), (VERSION, [7u8; 32], true));
        let read: MidHelloRead = postcard::from_bytes(&newest).unwrap();
        assert_eq!(read.net, Some(net));
        let reject = postcard::to_stdvec(&Reply::Reject("wrong code".into())).unwrap();
        assert!(matches!(reply(&reject), Reply::Reject(r) if r == "wrong code"));
    }
}
