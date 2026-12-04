use std::{
    net::{Ipv4Addr, SocketAddrV4},
    num::NonZeroU16,
    sync::Arc,
    time::Duration,
};

use igd_next::{AddAnyPortError, GetExternalIpError, RemovePortError, SearchError, aio as aigd};
use n0_error::{e, stack_error};
use tracing::debug;

use super::Metrics;

pub type Gateway = aigd::Gateway<aigd::tokio::Tokio>;

use crate::{Protocol, defaults::UPNP_SEARCH_TIMEOUT as SEARCH_TIMEOUT};

/// Finds the UPnP gateway, asking the default gateway directly first.
///
/// Carrick: upstream sends only a multicast M-SEARCH from `0.0.0.0`. On Windows
/// that goes out the interface with the best multicast route metric, which on PCs
/// with disconnected virtual Wi-Fi adapters ("Wi-Fi 2", Wi-Fi Direct) is one of
/// them; and over Wi-Fi a multicast search often gets no answer anyway. Seen
/// 2026-12-02 with an ASUS RT-AC87R: multicast went unanswered, while a unicast
/// M-SEARCH to the gateway was answered in 63 ms every time. So: unicast to the
/// gateway first, then multicast from the local IP (right interface), each with
/// the usual timeout.
async fn search_gateway(local_ip: Ipv4Addr, gateway_ip: Ipv4Addr) -> Result<Gateway, SearchError> {
    let bind_addr = if local_ip.is_unspecified() {
        igd_next::SearchOptions::default().bind_addr
    } else {
        std::net::SocketAddr::new(local_ip.into(), 0)
    };
    if !gateway_ip.is_unspecified() {
        let mut opts = igd_next::SearchOptions::default();
        opts.bind_addr = bind_addr;
        opts.broadcast_address = std::net::SocketAddr::new(gateway_ip.into(), 1900);
        opts.timeout = Some(SEARCH_TIMEOUT);
        match aigd::tokio::search_gateway(opts).await {
            Ok(gateway) => return Ok(gateway),
            Err(e) => debug!("upnp: unicast search to {gateway_ip} failed: {e}"),
        }
    }
    let mut opts = igd_next::SearchOptions::default();
    opts.bind_addr = bind_addr;
    opts.timeout = Some(SEARCH_TIMEOUT);
    aigd::tokio::search_gateway(opts).await
}

/// Seconds we ask the router to maintain the port mapping. Use 2 hours for now.
const PORT_MAPPING_LEASE_DURATION_SECONDS: u32 = 2 * 60 * 60;

/// Tailscale uses the recommended port mapping lifetime for PMP, which is 2 hours. So we assume a
/// half lifetime of 1h. See <https://datatracker.ietf.org/doc/html/rfc6886#section-3.3>
const HALF_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// Name with which we register the mapping in the router.
const PORT_MAPPING_DESCRIPTION: &str = "iroh-portmap";

#[derive(derive_more::Debug, Clone)]
pub struct Mapping {
    /// Protocol for this mapping.
    protocol: igd_next::PortMappingProtocol,
    /// The internet Gateway device (router) used to create this mapping.
    #[debug("{}", gateway)]
    gateway: Gateway,
    /// The external address obtained by this mapping.
    external_ip: Ipv4Addr,
    /// External port obtained by this mapping.
    external_port: NonZeroU16,
}

#[allow(missing_docs)]
#[stack_error(derive, add_meta, std_sources, from_sources)]
#[non_exhaustive]
pub enum Error {
    #[error("Zero external port")]
    ZeroExternalPort {},
    #[error("igd device's external ip is ipv6")]
    NotIpv4 {},
    #[error("Remove Port")]
    RemovePort { source: RemovePortError },
    #[error("Search")]
    Search { source: SearchError },
    #[error("Get external IP")]
    GetExternalIp { source: GetExternalIpError },
    #[error("Add any port")]
    AddAnyPort { source: AddAnyPortError },
    #[error("IO")]
    Io { source: std::io::Error },
}

impl Mapping {
    pub(crate) async fn new(
        protocol: Protocol,
        local_addr: Ipv4Addr,
        gateway_ip: Ipv4Addr,
        port: NonZeroU16,
        gateway: Option<Gateway>,
        preferred_port: Option<NonZeroU16>,
    ) -> Result<Self, Error> {
        let local_addr = SocketAddrV4::new(local_addr, port.into());

        // search for a gateway if there is not one already
        let gateway = if let Some(known_gateway) = gateway {
            known_gateway
        } else {
            search_gateway(*local_addr.ip(), gateway_ip).await?
        };

        let std::net::IpAddr::V4(external_ip) = gateway.get_external_ip().await? else {
            return Err(e!(Error::NotIpv4));
        };

        let protocol = match protocol {
            Protocol::Udp => igd_next::PortMappingProtocol::UDP,
            Protocol::Tcp => igd_next::PortMappingProtocol::TCP,
        };

        // if we are trying to get a specific external port, try this first. If this fails, default
        // to try to get any port
        if let Some(external_port) = preferred_port
            && gateway
                .add_port(
                    protocol,
                    external_port.into(),
                    local_addr.into(),
                    PORT_MAPPING_LEASE_DURATION_SECONDS,
                    PORT_MAPPING_DESCRIPTION,
                )
                .await
                .is_ok()
        {
            return Ok(Mapping {
                protocol,
                gateway,
                external_ip,
                external_port,
            });
        }

        let external_port = gateway
            .add_any_port(
                protocol,
                local_addr.into(),
                PORT_MAPPING_LEASE_DURATION_SECONDS,
                PORT_MAPPING_DESCRIPTION,
            )
            .await?
            .try_into()
            .map_err(|_| e!(Error::ZeroExternalPort))?;

        Ok(Mapping {
            protocol,
            gateway,
            external_ip,
            external_port,
        })
    }

    pub fn half_lifetime(&self) -> Duration {
        HALF_LIFETIME
    }

    /// Releases the mapping.
    pub(crate) async fn release(self) -> Result<(), Error> {
        let Mapping {
            gateway,
            external_port,
            protocol,
            ..
        } = self;
        gateway.remove_port(protocol, external_port.into()).await?;
        Ok(())
    }

    /// Returns the external gateway ip and port that can be used to contact this node.
    pub fn external(&self) -> (Ipv4Addr, NonZeroU16) {
        (self.external_ip, self.external_port)
    }
}

/// Searches for UPnP gateways.
pub async fn probe_available(
    metrics: &Arc<Metrics>,
    local_ip: Ipv4Addr,
    gateway_ip: Ipv4Addr,
) -> Option<Gateway> {
    metrics.upnp_probes.inc();

    let res = search_gateway(local_ip, gateway_ip).await;

    match res {
        Ok(gateway) => Some(gateway),
        Err(e) => {
            metrics.upnp_probes_failed.inc();
            debug!("upnp probe failed: {e}");
            None
        }
    }
}
