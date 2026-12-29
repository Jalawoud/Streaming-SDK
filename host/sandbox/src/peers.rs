//! Operator-owned destinations for isolated network senders.
use super::Error;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, net::SocketAddr};
use streaming_host_sdk::privileges::{NetworkTransport, Operation};

pub use streaming_host_sdk::network::streaming::MAX_CHUNK as MAX_CONNECTED_CHUNK;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PeerGrant {
    pub transport: NetworkTransport,
    pub name: String,
    pub peer: SocketAddr,
}

impl PeerGrant {
    /// Verify a connection the trusted application already established for
    /// a reviewed peer. This performs no resolution, dialing or redirection.
    pub fn connected_tcp(
        name: String,
        approved: SocketAddr,
        stream: &std::net::TcpStream,
    ) -> Result<Self, Error> {
        let grant = Self {
            transport: NetworkTransport::Tcp,
            name,
            peer: approved,
        };
        Self::operations(std::slice::from_ref(&grant))?;
        if stream.peer_addr()? != approved {
            return Err("connected socket does not match the approved peer".into());
        }
        Ok(grant)
    }

    /// Validate the operator configuration before review. Include the complete
    /// mapping in the approval scope. A transport and address can identify only
    /// one operation because the wire API opens a sender by literal address.
    pub fn operations(peers: &[Self]) -> Result<Vec<Operation>, Error> {
        if peers.len() > 32 {
            return Err("too many named network peers".into());
        }
        let mut names = BTreeSet::new();
        let mut addresses = BTreeSet::new();
        let mut operations = Vec::with_capacity(peers.len());
        for grant in peers {
            let peer = grant.peer;
            if peer.port() == 0
                || peer.ip().is_unspecified()
                || peer.ip().to_canonical() != peer.ip()
                || matches!(peer, SocketAddr::V6(v6) if v6.flowinfo() != 0)
                || !names.insert((grant.transport, &grant.name))
                || !addresses.insert((grant.transport, peer))
            {
                return Err(
                    "expected a unique network name and exact destination per transport".into(),
                );
            }
            operations.push(grant.transport.operation(&grant.name)?);
        }
        Ok(operations)
    }
}

/// The host constructs a network broker from only the approved peers. The
/// broker must enforce those exact addresses, retain the live authorization
/// (including caller checks for serving RPCs) and report audited denials.
pub struct NamedNetwork {
    pub peers: Vec<PeerGrant>,
    pub provision: Box<dyn FnOnce(Vec<PeerGrant>) -> Result<super::NetworkChannel, Error> + Send>,
}

impl NamedNetwork {
    pub(super) fn prepare(
        self,
        approval: Option<&impl super::Supervision>,
    ) -> Result<Option<super::NetworkChannel>, Error> {
        let approval = approval
            .filter(|a| a.level() != super::Level::Root && !a.allows_worker("network"))
            .ok_or("named peers require an isolated, granular network approval")?;
        let operations = PeerGrant::operations(&self.peers)?;
        let selected: Vec<_> = self
            .peers
            .into_iter()
            .zip(operations)
            .filter_map(|(peer, op)| approval.allows_worker(&op.operation).then_some(peer))
            .collect();
        (!selected.is_empty())
            .then(|| (self.provision)(selected))
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn udp() -> PeerGrant {
        PeerGrant {
            transport: NetworkTransport::Udp,
            name: "video".into(),
            peer: "127.0.0.1:4567".parse().unwrap(),
        }
    }

    #[test]
    fn named_network_bindings_are_exact_and_unambiguous() {
        let mut peer = udp();
        peer.name = "other".into();
        assert!(PeerGrant::operations(&[udp(), peer.clone()]).is_err());
        peer = udp();
        peer.peer.set_port(4568);
        assert!(PeerGrant::operations(&[udp(), peer]).is_err());
        for address in [
            "127.0.0.1:0",
            "0.0.0.0:43",
            "[::]:43",
            "[::ffff:127.0.0.1]:43",
        ] {
            let grant = PeerGrant {
                peer: address.parse().unwrap(),
                ..udp()
            };
            assert!(PeerGrant::operations(&[grant]).is_err());
        }
    }

    #[test]
    fn provisioning_sees_only_the_approved_transport_and_endpoint() {
        use crate::{Local, Resources};
        use streaming_host_sdk::privileges::{EffectiveGrants, Level};
        let activation = Local::new(
            EffectiveGrants::new(
                Level::User,
                1,
                vec![NetworkTransport::Udp.operation("video").unwrap()],
            )
            .unwrap(),
        );
        let tcp = PeerGrant {
            transport: NetworkTransport::Tcp,
            ..udp()
        };
        let mut resources = Resources {
            named_network: Some(NamedNetwork {
                peers: vec![tcp.clone(), udp()],
                provision: Box::new(|selected| {
                    assert_eq!(selected.len(), 1);
                    assert_eq!(selected[0].transport, NetworkTransport::Udp);
                    assert_eq!(selected[0].peer, udp().peer);
                    Err("broker construction failed".into())
                }),
            }),
            ..Default::default()
        };
        assert_eq!(
            resources
                .prepare(Some(&activation))
                .unwrap_err()
                .to_string(),
            "broker construction failed"
        );
        let withheld = || Resources {
            named_network: Some(NamedNetwork {
                peers: vec![tcp.clone()],
                provision: Box::new(|_| panic!("withheld operation reached the host")),
            }),
            ..Default::default()
        };
        let mut resources = withheld();
        resources.prepare(Some(&activation)).unwrap();
        assert!(resources.network.is_none());
        assert!(withheld().prepare::<Local>(None).is_err());
    }
}
