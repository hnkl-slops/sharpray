//! Zero-configuration LAN host discovery via mDNS (`_sharpray._udp.local.`).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use sharpray_protocol::{HostCapabilities, MDNS_SERVICE_TYPE, PROTOCOL_VERSION, PeerOs};
use tokio::sync::mpsc;
use tracing::{debug, warn};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredHost {
    pub fullname: String,
    pub instance_id: String,
    pub display_name: String,
    pub os: PeerOs,
    pub virtual_gamepad: bool,
    pub active_players: u8,
    pub max_players: u8,
    pub addresses: Vec<IpAddr>,
    pub port: u16,
}

impl DiscoveredHost {
    /// Picks the best reachable LAN `SocketAddr` (preferring IPv4 LAN addresses).
    pub fn preferred_socket_addr(&self) -> Option<SocketAddr> {
        let ip = self
            .addresses
            .iter()
            .copied()
            .find(|ip| matches!(ip, IpAddr::V4(v4) if !v4.is_loopback()))
            .or_else(|| self.addresses.first().copied())?;
        Some(SocketAddr::new(ip, self.port))
    }
}

#[derive(Debug, Clone)]
pub enum DiscoveryEvent {
    HostUpsert(DiscoveredHost),
    HostRemoved(String),
}

pub struct LanDiscovery {
    daemon: Option<ServiceDaemon>,
    instance_id: String,
    registered_fullname: Option<String>,
}

impl LanDiscovery {
    /// Starts the mDNS daemon and begins browsing for Sharpray hosts on the LAN.
    /// Gracefully degrades (no panic) if multicast UDP is restricted by the OS/sandbox.
    pub fn start() -> (Self, mpsc::UnboundedReceiver<DiscoveryEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let instance_id = format!("sr-{:08x}", rand::random::<u32>());

        let daemon = match ServiceDaemon::new() {
            Ok(d) => {
                match d.browse(MDNS_SERVICE_TYPE) {
                    Ok(browse_rx) => {
                        let own_id = instance_id.clone();
                        std::thread::Builder::new()
                            .name("sharpray-mdns-browser".into())
                            .spawn(move || {
                                while let Ok(event) = browse_rx.recv() {
                                    match event {
                                        ServiceEvent::ServiceResolved(info) => {
                                            if let Some(host) =
                                                parse_resolved_service(&info, &own_id)
                                            {
                                                let _ = tx.send(DiscoveryEvent::HostUpsert(host));
                                            }
                                        }
                                        ServiceEvent::ServiceRemoved(_ty, fullname) => {
                                            let _ = tx.send(DiscoveryEvent::HostRemoved(fullname));
                                        }
                                        _ => {}
                                    }
                                }
                            })
                            .ok();
                    }
                    Err(err) => {
                        warn!("mDNS browse unavailable: {err}");
                    }
                }
                Some(d)
            }
            Err(err) => {
                warn!("mDNS daemon unavailable (manual IP connection still works): {err}");
                None
            }
        };

        (
            Self {
                daemon,
                instance_id,
                registered_fullname: None,
            },
            rx,
        )
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// Advertises this machine as an active Sharpray streaming host on the LAN.
    pub fn publish_host(
        &mut self,
        display_name: &str,
        port: u16,
        capabilities: HostCapabilities,
        active_players: u8,
    ) -> anyhow::Result<()> {
        let Some(daemon) = &self.daemon else {
            return Ok(());
        };

        let local_ip = detect_primary_lan_ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let host_label = format!("{}.local.", self.instance_id);

        let mut props = HashMap::new();
        props.insert("id".to_string(), self.instance_id.clone());
        props.insert("name".to_string(), display_name.to_string());
        props.insert("os".to_string(), PeerOs::current().label().to_string());
        props.insert(
            "vpad".to_string(),
            if capabilities.virtual_gamepad {
                "1"
            } else {
                "0"
            }
            .to_string(),
        );
        props.insert("players".to_string(), active_players.to_string());
        props.insert(
            "max_players".to_string(),
            capabilities.max_players.to_string(),
        );
        props.insert("ver".to_string(), PROTOCOL_VERSION.to_string());

        let service_info = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &self.instance_id,
            &host_label,
            local_ip,
            port,
            props,
        )?;
        let fullname = service_info.get_fullname().to_string();
        daemon.register(service_info)?;
        debug!("Published Sharpray mDNS service: {fullname} on {local_ip}:{port}");
        self.registered_fullname = Some(fullname);
        Ok(())
    }

    pub fn unpublish_host(&mut self) {
        if let (Some(daemon), Some(fullname)) = (&self.daemon, self.registered_fullname.take()) {
            let _ = daemon.unregister(&fullname);
        }
    }
}

impl Drop for LanDiscovery {
    fn drop(&mut self) {
        self.unpublish_host();
        if let Some(daemon) = self.daemon.take() {
            let _ = daemon.shutdown();
        }
    }
}

fn parse_resolved_service(info: &ServiceInfo, own_instance_id: &str) -> Option<DiscoveredHost> {
    let props = info.get_properties();
    let instance_id = props
        .get_property_val_str("id")
        .unwrap_or_else(|| info.get_fullname())
        .to_string();

    if instance_id == own_instance_id {
        return None;
    }

    let display_name = props
        .get_property_val_str("name")
        .unwrap_or("Sharpray Host")
        .to_string();
    let os = match props.get_property_val_str("os").unwrap_or("Other") {
        "Windows" => PeerOs::Windows,
        "Linux" => PeerOs::Linux,
        "macOS" => PeerOs::MacOs,
        _ => PeerOs::Other,
    };
    let virtual_gamepad = props.get_property_val_str("vpad").unwrap_or("0") == "1";
    let active_players = props
        .get_property_val_str("players")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(0);
    let max_players = props
        .get_property_val_str("max_players")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(4);

    let addresses: Vec<IpAddr> = info.get_addresses().iter().copied().collect();
    if addresses.is_empty() {
        return None;
    }

    Some(DiscoveredHost {
        fullname: info.get_fullname().to_string(),
        instance_id,
        display_name,
        os,
        virtual_gamepad,
        active_players,
        max_players,
        addresses,
        port: info.get_port(),
    })
}

/// Returns the local machine's human-readable hostname.
pub fn local_machine_name() -> String {
    hostname::get()
        .ok()
        .and_then(|os| os.into_string().ok())
        .unwrap_or_else(|| format!("Sharpray-{}", PeerOs::current().label()))
}

/// Detects the primary outbound LAN IP address without transmitting any packets.
pub fn detect_primary_lan_ip() -> Option<IpAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:80").ok()?;
    sock.local_addr().ok().map(|a| a.ip())
}
