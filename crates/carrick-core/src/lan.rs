//! Finding the sender of a code on the same network, without the Internet.
//!
//! A four-word code already gives the receiver the sender's endpoint id (see
//! `access`): what it lacks is where to reach it. Over the Internet that comes
//! from n0's DNS. Here the receiver also asks its own network: a small UDP
//! message, "who is <id>?", to a multicast group and to the broadcast
//! address. The sender with that id answers with its addresses, and they go
//! into the address book the endpoint dials from.
//!
//! Nothing secret travels: the id is a public key, and the connection that
//! follows is checked against it and still has to prove it holds the code.
//! A wrong or forged answer can only point at an address that fails.

use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    time::Duration,
};

use anyhow::{Context, Result};
use iroh::{address_lookup::MemoryLookup, Endpoint, EndpointAddr, EndpointId};
use n0_future::task::AbortOnDropHandle;
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;

/// Where questions go: a group of the organization-local multicast range,
/// which routers do not forward out of the network, and a fixed port.
pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 76, 43);
pub const PORT: u16 = 47819;

const MAGIC: &[u8; 8] = b"carrick1";

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Message {
    /// "Who is this endpoint?"
    Who([u8; 32]),
    /// "I am, and this is where I am."
    Here([u8; 32], Vec<SocketAddr>),
}

fn encode(msg: &Message) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend(postcard::to_stdvec(msg).expect("encode a LAN message"));
    out
}

fn decode(bytes: &[u8]) -> Option<Message> {
    postcard::from_bytes(bytes.strip_prefix(MAGIC.as_slice())?).ok()
}

/// The IPv4 addresses of this computer's network cards that the endpoint
/// uses, to ask and listen on each of them: with several (Wi-Fi, cable, a
/// VPN, WSL) the system would otherwise pick only one.
fn interfaces(endpoint: &Endpoint) -> BTreeSet<Ipv4Addr> {
    endpoint
        .addr()
        .ip_addrs()
        .filter_map(|a| match a.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
            _ => None,
        })
        .collect()
}

/// A socket on the shared port, so that every sender on this computer can
/// listen on it at once: each gets its own copy of every question.
fn shared_socket() -> Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(all(unix, not(any(target_os = "solaris", target_os = "illumos"))))]
    socket.set_reuse_port(true)?;
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, PORT)).into())?;
    socket.set_nonblocking(true)?;
    Ok(UdpSocket::from_std(socket.into())?)
}

/// For a sender with a code: answers questions for its id, for as long as
/// the handle lives. If the port cannot be opened, receivers on the network
/// can still find it through the Internet.
pub fn answer(endpoint: Endpoint) -> AbortOnDropHandle<()> {
    AbortOnDropHandle::new(tokio::spawn(async move {
        let socket = match shared_socket() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("cannot listen for receivers on this network (port {PORT}): {e:#}");
                return;
            }
        };
        let mut joined = BTreeSet::new();
        let _ = socket.join_multicast_v4(GROUP, Ipv4Addr::UNSPECIFIED);
        let me = *endpoint.id().as_bytes();
        let mut buf = [0u8; 2048];
        loop {
            // Network cards come and go (a laptop moving to Wi-Fi): join the
            // group on each one the endpoint now uses.
            for ip in interfaces(&endpoint) {
                if joined.insert(ip) {
                    let _ = socket.join_multicast_v4(GROUP, ip);
                }
            }
            let (len, from) = match tokio::time::timeout(Duration::from_secs(5), socket.recv_from(&mut buf)).await {
                Ok(Ok(got)) => got,
                Ok(Err(e)) => {
                    // Windows reports an earlier failed send this way; go on.
                    tracing::debug!("LAN answer socket: {e}");
                    continue;
                }
                Err(_) => continue,
            };
            if decode(&buf[..len]) == Some(Message::Who(me)) {
                let addrs: Vec<SocketAddr> = endpoint.addr().ip_addrs().copied().collect();
                if !addrs.is_empty() {
                    let _ = socket.send_to(&encode(&Message::Here(me, addrs)), from).await;
                }
            }
        }
    }))
}

/// For a receiver with a code: asks the network for `id` once, waits up to
/// `wait` for an answer and puts the addresses it gets in `book`. True if
/// the sender answered.
pub async fn find(endpoint: &Endpoint, book: &MemoryLookup, id: EndpointId, wait: Duration) -> Result<bool> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_broadcast(true)?;
    socket.set_multicast_ttl_v4(1)?;
    socket.set_multicast_loop_v4(true)?;
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)).into())?;
    socket.set_nonblocking(true)?;
    let std_socket: std::net::UdpSocket = socket.into();
    let question = encode(&Message::Who(*id.as_bytes()));

    // Through every network card, and once more as the system chooses.
    let group = SocketAddrV4::new(GROUP, PORT);
    for ip in interfaces(endpoint) {
        let s = socket2::SockRef::from(&std_socket);
        if s.set_multicast_if_v4(&ip).is_ok() {
            let _ = std_socket.send_to(&question, group);
        }
    }
    let _ = socket2::SockRef::from(&std_socket).set_multicast_if_v4(&Ipv4Addr::UNSPECIFIED);
    let _ = std_socket.send_to(&question, group);
    let _ = std_socket.send_to(&question, SocketAddrV4::new(Ipv4Addr::BROADCAST, PORT));

    let socket = UdpSocket::from_std(std_socket).context("LAN question socket")?;
    let mut buf = [0u8; 2048];
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let got = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await;
        let Ok(got) = got else { return Ok(false) };
        let Ok((len, _from)) = got else { continue };
        if let Some(Message::Here(who, addrs)) = decode(&buf[..len]) {
            if who == *id.as_bytes() && !addrs.is_empty() {
                let mut addr = EndpointAddr::new(id);
                for a in addrs {
                    addr = addr.with_ip_addr(a);
                }
                book.add_endpoint_info(addr);
                return Ok(true);
            }
        }
    }
}

/// For a receiver with a code: keeps asking every few seconds, for as long
/// as the handle lives, so a sender that starts later is found too.
pub fn keep_finding(endpoint: Endpoint, book: MemoryLookup, id: EndpointId) -> AbortOnDropHandle<()> {
    AbortOnDropHandle::new(tokio::spawn(async move {
        loop {
            if let Err(e) = find(&endpoint, &book, id, Duration::from_secs(2)).await {
                tracing::debug!("asking this network for the sender: {e:#}");
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_and_strangers_are_ignored() {
        let here = Message::Here([7; 32], vec!["192.168.1.20:5000".parse().unwrap()]);
        assert_eq!(decode(&encode(&here)), Some(here));
        assert_eq!(decode(&encode(&Message::Who([1; 32]))), Some(Message::Who([1; 32])));
        assert_eq!(decode(b"something else entirely"), None);
        assert_eq!(decode(b"carrick1"), None);
    }
}
