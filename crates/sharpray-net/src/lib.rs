//! QUIC (single UDP port) host & client networking for Sharpray.
//!
//! - Reliable bi-directional stream: zero-PIN instant handshake, keyframe PLI, keyboard/mouse button transitions, RTT ping/pong.
//! - Unreliable QUIC datagrams (RFC 9221): 1-to-many H.264 video broadcast + 250Hz gamepad & mouse motion.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use bytes::Bytes;
use quinn::{ClientConfig, Endpoint, RecvStream, SendStream, ServerConfig, TransportConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sharpray_capture::Yuv420pFrame;
use sharpray_codec::{H264StreamDecoder, VideoReassembler, packetize_frame};
use sharpray_protocol::{
    AudioPacket, ControlMessage, DatagramPacket, DesktopControlInput, GamepadRumble, GamepadState,
    HostCapabilities, MIN_COMPATIBLE_PROTOCOL_VERSION, PROTOCOL_VERSION, PeerOs, PointerDatagram,
    StreamConfig, VideoCodec,
};

pub type AudioPacketSink = Arc<dyn Fn(AudioPacket) + Send + Sync>;
use tokio::sync::{RwLock, mpsc, watch};
use tracing::{debug, info, warn};

const ALPN_SHARPRAY: &[u8] = b"sharpray/2";

pub fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

#[allow(deprecated)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn build_low_latency_transport() -> Arc<TransportConfig> {
    let mut transport = TransportConfig::default();
    transport.datagram_receive_buffer_size(Some(8 * 1024 * 1024));
    transport.datagram_send_buffer_size(8 * 1024 * 1024);
    transport.keep_alive_interval(Some(Duration::from_secs(2)));
    if let Ok(idle) = Duration::from_secs(10).try_into() {
        transport.max_idle_timeout(Some(idle));
    }
    Arc::new(transport)
}

fn build_server_config() -> anyhow::Result<ServerConfig> {
    let cert = rcgen::generate_simple_self_signed(vec!["sharpray.local".to_string()])?;
    let cert_der = CertificateDer::from(cert.cert);
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()));

    let mut tls = rustls::ServerConfig::builder_with_provider(ring_provider())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)?;
    tls.alpn_protocols = vec![ALPN_SHARPRAY.to_vec()];

    let quic_tls = quinn::crypto::rustls::QuicServerConfig::try_from(tls)?;
    let mut server_cfg = ServerConfig::with_crypto(Arc::new(quic_tls));
    server_cfg.transport_config(build_low_latency_transport());
    Ok(server_cfg)
}

#[derive(Debug)]
struct LanSelfSignedVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for LanSelfSignedVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn build_client_config() -> anyhow::Result<ClientConfig> {
    let provider = ring_provider();
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(LanSelfSignedVerifier { provider }))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN_SHARPRAY.to_vec()];

    let quic_tls = quinn::crypto::rustls::QuicClientConfig::try_from(tls)?;
    let mut client_cfg = ClientConfig::new(Arc::new(quic_tls));
    client_cfg.transport_config(build_low_latency_transport());
    Ok(client_cfg)
}

async fn write_control(send: &mut SendStream, msg: &ControlMessage) -> anyhow::Result<()> {
    let bytes = msg.encode_framed()?;
    send.write_all(&bytes).await?;
    Ok(())
}

async fn read_control(recv: &mut RecvStream) -> anyhow::Result<Option<ControlMessage>> {
    let mut len_buf = [0u8; 4];
    match recv.read_exact(&mut len_buf).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let len = u32::from_le_bytes(len_buf);
    if len > ControlMessage::MAX_FRAME_LEN {
        anyhow::bail!("control message too large: {len}");
    }
    let mut payload = vec![0u8; len as usize];
    recv.read_exact(&mut payload).await?;
    Ok(Some(ControlMessage::decode_payload(&payload)?))
}

#[derive(Debug, Clone)]
pub struct ConnectedClientInfo {
    pub peer_id: u64,
    pub addr: SocketAddr,
    pub name: String,
    pub os: PeerOs,
    pub player_slot: Option<u8>,
}

#[derive(Debug, Clone)]
pub enum HostEvent {
    ClientConnected(ConnectedClientInfo),
    ClientDisconnected {
        peer_id: u64,
        player_slot: Option<u8>,
    },
    GamepadInput {
        peer_id: u64,
        player_slot: Option<u8>,
        state: GamepadState,
    },
    PointerInput {
        peer_id: u64,
        event: PointerDatagram,
    },
    DesktopControl {
        peer_id: u64,
        event: DesktopControlInput,
    },
    KeyframeRequested,
}

struct PeerHandle {
    info: ConnectedClientInfo,
    conn: quinn::Connection,
}

/// Active Sharpray Host Server (1-to-many video datagram fan-out + multi-player input receiver).
#[derive(Clone)]
pub struct HostServer {
    endpoint: Endpoint,
    local_addr: SocketAddr,
    peers: Arc<RwLock<HashMap<u64, PeerHandle>>>,
}

impl HostServer {
    pub async fn bind(
        bind_addr: SocketAddr,
        host_name: String,
        capabilities: HostCapabilities,
        stream_config: StreamConfig,
    ) -> anyhow::Result<(Self, mpsc::UnboundedReceiver<HostEvent>)> {
        let server_cfg = build_server_config()?;
        let endpoint = Endpoint::server(server_cfg, bind_addr)
            .with_context(|| format!("failed to bind QUIC host on {bind_addr}"))?;
        let local_addr = endpoint.local_addr()?;

        let peers: Arc<RwLock<HashMap<u64, PeerHandle>>> = Arc::new(RwLock::new(HashMap::new()));
        let (event_tx, event_rx) = mpsc::unbounded_channel();

        let accept_endpoint = endpoint.clone();
        let accept_peers = peers.clone();
        let next_peer_id = Arc::new(AtomicU64::new(1));

        tokio::spawn(async move {
            while let Some(incoming) = accept_endpoint.accept().await {
                let peers_map = accept_peers.clone();
                let tx = event_tx.clone();
                let host_name = host_name.clone();
                let peer_id = next_peer_id.fetch_add(1, Ordering::Relaxed);

                tokio::spawn(async move {
                    if let Err(err) = handle_incoming_client(
                        incoming,
                        peer_id,
                        host_name,
                        capabilities,
                        stream_config,
                        peers_map,
                        tx,
                    )
                    .await
                    {
                        debug!("client #{peer_id} session ended: {err:#}");
                    }
                });
            }
        });

        info!("Sharpray QUIC host listening on {local_addr}");
        Ok((
            Self {
                endpoint,
                local_addr,
                peers,
            },
            event_rx,
        ))
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn has_connected_peers_blocking(&self) -> bool {
        self.peers.try_read().map(|g| !g.is_empty()).unwrap_or(true)
    }

    pub async fn connected_count(&self) -> usize {
        self.peers.read().await.len()
    }

    /// Packetizes an encoded H.264 (or test) frame once and fans out QUIC datagrams to all connected clients.
    #[allow(clippy::too_many_arguments)]
    pub async fn broadcast_video_frame(
        &self,
        frame_id: u64,
        capture_timestamp_us: u64,
        encode_duration_us: u16,
        width: u16,
        height: u16,
        is_keyframe: bool,
        codec: VideoCodec,
        encoded_bytes: &[u8],
    ) {
        let peers = self.peers.read().await;
        if peers.is_empty() {
            return;
        }
        let fragments = packetize_frame(
            frame_id,
            capture_timestamp_us,
            encode_duration_us,
            width,
            height,
            is_keyframe,
            codec,
            encoded_bytes,
        );
        for frag in fragments {
            let wire = Bytes::from(DatagramPacket::Video(frag).encode());
            for peer in peers.values() {
                let _ = peer.conn.send_datagram(wire.clone());
            }
        }
    }

    pub async fn send_rumble(&self, rumble: GamepadRumble) {
        let peers = self.peers.read().await;
        let wire = Bytes::from(DatagramPacket::Rumble(rumble).encode());
        for peer in peers.values() {
            if peer.info.player_slot == Some(rumble.player_slot) {
                let _ = peer.conn.send_datagram(wire);
                break;
            }
        }
    }

    pub async fn broadcast_audio_packet(&self, packet: AudioPacket) {
        let peers = self.peers.read().await;
        if peers.is_empty() {
            return;
        }
        let wire = Bytes::from(DatagramPacket::Audio(packet).encode());
        for peer in peers.values() {
            let _ = peer.conn.send_datagram(wire.clone());
        }
    }

    pub fn shutdown(&self) {
        self.endpoint.close(0u32.into(), b"host_stopped");
    }
}

async fn allocate_player_slot(
    peers: &RwLock<HashMap<u64, PeerHandle>>,
    max_players: u8,
) -> Option<u8> {
    let guard = peers.read().await;
    for slot in 0..max_players {
        let taken = guard.values().any(|p| p.info.player_slot == Some(slot));
        if !taken {
            return Some(slot);
        }
    }
    None
}

async fn handle_incoming_client(
    incoming: quinn::Incoming,
    peer_id: u64,
    host_name: String,
    capabilities: HostCapabilities,
    stream_config: StreamConfig,
    peers: Arc<RwLock<HashMap<u64, PeerHandle>>>,
    event_tx: mpsc::UnboundedSender<HostEvent>,
) -> anyhow::Result<()> {
    let conn = incoming.await?;
    let remote_addr = conn.remote_address();
    let (mut send, mut recv) = conn.accept_bi().await?;

    let Some(ControlMessage::Hello {
        protocol_version,
        client_name,
        os,
        request_gamepad,
    }) = read_control(&mut recv).await?
    else {
        anyhow::bail!("expected Hello message from {remote_addr}");
    };

    if !(MIN_COMPATIBLE_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&protocol_version) {
        write_control(
            &mut send,
            &ControlMessage::Reject {
                reason: format!(
                    "version mismatch (client=v{protocol_version}, host=v{PROTOCOL_VERSION}) — please update Sharpray on both PCs"
                ),
            },
        )
        .await?;
        let _ = send.finish();
        let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
        return Ok(());
    }

    let assigned_player_slot = if request_gamepad {
        allocate_player_slot(&peers, capabilities.max_players).await
    } else {
        None
    };

    write_control(
        &mut send,
        &ControlMessage::Welcome {
            host_name,
            os: PeerOs::current(),
            capabilities,
            stream_config,
            assigned_player_slot,
        },
    )
    .await?;

    let info = ConnectedClientInfo {
        peer_id,
        addr: remote_addr,
        name: client_name,
        os,
        player_slot: assigned_player_slot,
    };

    peers.write().await.insert(
        peer_id,
        PeerHandle {
            info: info.clone(),
            conn: conn.clone(),
        },
    );
    let _ = event_tx.send(HostEvent::ClientConnected(info));
    // Immediately force an H.264 IDR keyframe so the newly connected client begins decoding right away.
    let _ = event_tx.send(HostEvent::KeyframeRequested);

    // Datagram reader for 250Hz gamepad packets + zero-HOL mouse motion/wheel packets.
    let dgram_conn = conn.clone();
    let dgram_tx = event_tx.clone();
    let dgram_task = tokio::spawn(async move {
        let mut latest_seq: Option<u32> = None;
        while let Ok(bytes) = dgram_conn.read_datagram().await {
            match DatagramPacket::decode(&bytes) {
                Ok(DatagramPacket::Gamepad(state)) => {
                    let is_newer = latest_seq.is_none_or(|prev| {
                        state.seq.wrapping_sub(prev) < 0x8000_0000 && state.seq != prev
                    });
                    if is_newer {
                        latest_seq = Some(state.seq);
                        let _ = dgram_tx.send(HostEvent::GamepadInput {
                            peer_id,
                            player_slot: assigned_player_slot,
                            state,
                        });
                    }
                }
                Ok(DatagramPacket::Pointer(event)) => {
                    let _ = dgram_tx.send(HostEvent::PointerInput { peer_id, event });
                }
                _ => {}
            }
        }
    });

    // Reliable control stream loop (Ping/Pong, Keyframe PLI, Mouse/Keyboard button transitions).
    while let Ok(Some(msg)) = read_control(&mut recv).await {
        match msg {
            ControlMessage::Ping {
                client_timestamp_us,
            } => {
                let _ = write_control(
                    &mut send,
                    &ControlMessage::Pong {
                        client_timestamp_us,
                        host_timestamp_us: now_micros(),
                    },
                )
                .await;
            }
            ControlMessage::RequestKeyframe { .. } => {
                let _ = event_tx.send(HostEvent::KeyframeRequested);
            }
            ControlMessage::DesktopInput(event) => {
                let _ = event_tx.send(HostEvent::DesktopControl { peer_id, event });
            }
            ControlMessage::Disconnect => break,
            _ => {}
        }
    }

    dgram_task.abort();
    peers.write().await.remove(&peer_id);
    let _ = event_tx.send(HostEvent::ClientDisconnected {
        peer_id,
        player_slot: assigned_player_slot,
    });
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct ClientTelemetry {
    pub rtt_ms: f32,
    pub video_fps: f32,
    pub host_encode_ms: f32,
    pub client_decode_ms: f32,
    pub dropped_frames: u64,
    pub frames_received: u64,
}

#[derive(Debug, Clone)]
pub enum ClientEvent {
    Connected {
        host_name: String,
        host_os: PeerOs,
        capabilities: HostCapabilities,
        stream_config: StreamConfig,
        assigned_player_slot: Option<u8>,
    },
    Rumble(GamepadRumble),
    Telemetry(ClientTelemetry),
    Disconnected(String),
}

/// Active Sharpray Client Session connected to a LAN Host.
#[derive(Clone)]
pub struct ClientSession {
    endpoint: Endpoint,
    conn: quinn::Connection,
    ctrl_out_tx: mpsc::UnboundedSender<ControlMessage>,
}

impl ClientSession {
    pub async fn connect(
        host_addr: SocketAddr,
        client_name: String,
        request_gamepad: bool,
        audio_sink: Option<AudioPacketSink>,
    ) -> anyhow::Result<(
        Self,
        mpsc::UnboundedReceiver<ClientEvent>,
        watch::Receiver<Option<Arc<Yuv420pFrame>>>,
    )> {
        let client_cfg = build_client_config()?;
        let bind_addr: SocketAddr = if host_addr.is_ipv6() {
            "[::]:0".parse().unwrap()
        } else {
            "0.0.0.0:0".parse().unwrap()
        };

        let mut endpoint = Endpoint::client(bind_addr)?;
        endpoint.set_default_client_config(client_cfg);

        let conn = endpoint
            .connect(host_addr, "sharpray.local")?
            .await
            .with_context(|| format!("failed to connect to Sharpray host at {host_addr}"))?;

        let (mut send, mut recv) = conn.open_bi().await?;
        write_control(
            &mut send,
            &ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name,
                os: PeerOs::current(),
                request_gamepad,
            },
        )
        .await?;

        let welcome = read_control(&mut recv)
            .await?
            .context("host closed control stream during handshake")?;

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (frame_tx, frame_rx) = watch::channel::<Option<Arc<Yuv420pFrame>>>(None);
        let (ctrl_out_tx, mut ctrl_out_rx) = mpsc::unbounded_channel::<ControlMessage>();

        let initial_codec = match welcome {
            ControlMessage::Welcome {
                host_name,
                os,
                capabilities,
                stream_config,
                assigned_player_slot,
            } => {
                let codec = stream_config.codec;
                let _ = event_tx.send(ClientEvent::Connected {
                    host_name,
                    host_os: os,
                    capabilities,
                    stream_config,
                    assigned_player_slot,
                });
                codec
            }
            ControlMessage::Reject { reason } => {
                anyhow::bail!("host rejected connection: {reason}");
            }
            other => {
                anyhow::bail!("unexpected handshake reply: {other:?}");
            }
        };

        let rtt_us_shared = Arc::new(AtomicU64::new(0));

        // Datagram receive + H.264 decode loop
        let dgram_conn = conn.clone();
        let dgram_events = event_tx.clone();
        let rtt_for_dgram = rtt_us_shared.clone();
        let pli_tx = ctrl_out_tx.clone();
        tokio::spawn(async move {
            let mut h264_decoder = if initial_codec == VideoCodec::H264 {
                match tokio::task::spawn_blocking(H264StreamDecoder::new).await {
                    Ok(Ok(dec)) => Some(dec),
                    Ok(Err(err)) => {
                        warn!("H.264 decoder init failed ({err:#}); waiting for raw fallback");
                        None
                    }
                    Err(_) => None,
                }
            } else {
                None
            };

            let mut reassembler = VideoReassembler::new(6);
            let mut frames_received: u64 = 0;
            let mut window_frames: u32 = 0;
            let mut window_start = Instant::now();
            let mut last_pli_at = Instant::now() - Duration::from_secs(1);

            while let Ok(bytes) = dgram_conn.read_datagram().await {
                match DatagramPacket::decode(&bytes) {
                    Ok(DatagramPacket::Video(frag)) => {
                        let (maybe_frame, gap_detected) = reassembler.push_fragment(frag);
                        if gap_detected && last_pli_at.elapsed() >= Duration::from_millis(200) {
                            last_pli_at = Instant::now();
                            let _ = pli_tx.send(ControlMessage::RequestKeyframe {
                                last_frame_id: reassembler.latest_completed_frame(),
                            });
                        }

                        let Some(frame) = maybe_frame else {
                            continue;
                        };

                        let dec_start = Instant::now();
                        let decoded_yuv = match frame.codec {
                            VideoCodec::H264 => {
                                if h264_decoder.is_none() {
                                    h264_decoder = H264StreamDecoder::new().ok();
                                }
                                if let Some(dec) = h264_decoder.as_mut() {
                                    match dec.decode(
                                        frame.frame_id,
                                        frame.capture_timestamp_us,
                                        &frame.data,
                                    ) {
                                        Ok(Some(yuv)) => Some(yuv),
                                        Ok(None) | Err(_) => {
                                            if last_pli_at.elapsed() >= Duration::from_millis(250) {
                                                last_pli_at = Instant::now();
                                                let _ =
                                                    pli_tx.send(ControlMessage::RequestKeyframe {
                                                        last_frame_id: frame.frame_id,
                                                    });
                                            }
                                            None
                                        }
                                    }
                                } else {
                                    None
                                }
                            }
                            VideoCodec::RawYuv420pTest | VideoCodec::Hevc => {
                                frame.decode_if_raw_test()
                            }
                        };
                        let decode_ms = dec_start.elapsed().as_secs_f32() * 1000.0;

                        if let Some(yuv) = decoded_yuv {
                            frames_received += 1;
                            window_frames += 1;
                            let _ = frame_tx.send(Some(Arc::new(yuv)));

                            let win_elapsed = window_start.elapsed();
                            if win_elapsed >= Duration::from_millis(500) {
                                let fps = window_frames as f32 / win_elapsed.as_secs_f32();
                                window_frames = 0;
                                window_start = Instant::now();
                                let rtt_ms = rtt_for_dgram.load(Ordering::Relaxed) as f32 / 1000.0;
                                let _ =
                                    dgram_events.send(ClientEvent::Telemetry(ClientTelemetry {
                                        rtt_ms,
                                        video_fps: fps,
                                        host_encode_ms: f32::from(frame.encode_duration_us)
                                            / 1000.0,
                                        client_decode_ms: decode_ms,
                                        dropped_frames: reassembler.dropped_frames(),
                                        frames_received,
                                    }));
                            }
                        }
                    }
                    Ok(DatagramPacket::Rumble(r)) => {
                        let _ = dgram_events.send(ClientEvent::Rumble(r));
                    }
                    Ok(DatagramPacket::Audio(pkt)) => {
                        if let Some(sink) = &audio_sink {
                            sink(pkt);
                        }
                    }
                    _ => {}
                }
            }
        });

        // Multiplexed reliable control stream task (outbound DesktopInput / Keyframe PLI / Ping + inbound Pong).
        let ctrl_events = event_tx;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(500));
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        if write_control(&mut send, &ControlMessage::Ping {
                            client_timestamp_us: now_micros(),
                        }).await.is_err() {
                            let _ = ctrl_events.send(ClientEvent::Disconnected("connection closed".into()));
                            break;
                        }
                    }
                    Some(out_msg) = ctrl_out_rx.recv() => {
                        if write_control(&mut send, &out_msg).await.is_err() {
                            let _ = ctrl_events.send(ClientEvent::Disconnected("connection closed".into()));
                            break;
                        }
                    }
                    msg = read_control(&mut recv) => {
                        match msg {
                            Ok(Some(ControlMessage::Pong { client_timestamp_us, .. })) => {
                                let rtt = now_micros().saturating_sub(client_timestamp_us);
                                rtt_us_shared.store(rtt, Ordering::Relaxed);
                            }
                            Ok(Some(ControlMessage::Disconnect)) | Ok(None) | Err(_) => {
                                let _ = ctrl_events.send(ClientEvent::Disconnected("host disconnected".into()));
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
        });

        Ok((
            Self {
                endpoint,
                conn,
                ctrl_out_tx,
            },
            event_rx,
            frame_rx,
        ))
    }

    pub fn send_gamepad_state(&self, state: GamepadState) {
        let bytes = Bytes::from(DatagramPacket::Gamepad(state).encode());
        if let Err(err) = self.conn.send_datagram(bytes) {
            warn!("failed to send gamepad datagram: {err}");
        }
    }

    pub fn send_pointer_datagram(&self, ev: PointerDatagram) {
        let bytes = Bytes::from(DatagramPacket::Pointer(ev).encode());
        let _ = self.conn.send_datagram(bytes);
    }

    pub fn send_desktop_control(&self, ev: DesktopControlInput) {
        let _ = self.ctrl_out_tx.send(ControlMessage::DesktopInput(ev));
    }

    pub fn disconnect(&self) {
        let _ = self.ctrl_out_tx.send(ControlMessage::Disconnect);
        self.conn.close(0u32.into(), b"client_disconnect");
        self.endpoint.close(0u32.into(), b"client_disconnect");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sharpray_capture::{ScreenCapturer, SyntheticTestCapturer};
    use sharpray_protocol::{RemoteKey, buttons};

    #[tokio::test]
    async fn zero_pin_handshake_gamepad_keyboard_mouse_and_video() {
        let test_cfg = StreamConfig {
            width: 160,
            height: 90,
            target_fps: 60,
            bitrate_kbps: 5_000,
            codec: VideoCodec::RawYuv420pTest,
        };

        let (host, mut host_events) = HostServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            "TestHost".into(),
            HostCapabilities::for_current_os(),
            test_cfg,
        )
        .await
        .expect("bind host");

        let (audio_tx, mut audio_rx) = mpsc::unbounded_channel::<AudioPacket>();
        let (client, mut client_events, mut frame_rx) = ClientSession::connect(
            host.local_addr(),
            "TestClient".into(),
            true,
            Some(Arc::new(move |pkt| {
                let _ = audio_tx.send(pkt);
            })),
        )
        .await
        .expect("connect client");

        let connected = tokio::time::timeout(Duration::from_secs(2), client_events.recv())
            .await
            .expect("welcome timeout")
            .expect("client event");
        assert!(matches!(
            connected,
            ClientEvent::Connected {
                assigned_player_slot: Some(0),
                ..
            }
        ));

        // Drain ClientConnected + initial KeyframeRequested
        let ev1 = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(ev1, HostEvent::ClientConnected(_)));
        let ev2 = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(ev2, HostEvent::KeyframeRequested));

        // 1. Gamepad input datagram
        client.send_gamepad_state(GamepadState {
            seq: 1,
            client_timestamp_us: now_micros(),
            buttons: buttons::SOUTH,
            left_stick_x: 12000,
            ..Default::default()
        });
        let gp_ev = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(gp_ev, HostEvent::GamepadInput { .. }));

        // 2. Mouse motion datagram & Keyboard press control message
        client.send_pointer_datagram(PointerDatagram::MoveNormalized {
            x_norm: 32000,
            y_norm: 16000,
        });
        client.send_desktop_control(DesktopControlInput::Key {
            key: RemoteKey::Char('w'),
            pressed: true,
        });

        let mut saw_pointer = false;
        let mut saw_key = false;
        for _ in 0..2 {
            match tokio::time::timeout(Duration::from_secs(2), host_events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                HostEvent::PointerInput {
                    event:
                        PointerDatagram::MoveNormalized {
                            x_norm: 32000,
                            y_norm: 16000,
                        },
                    ..
                } => saw_pointer = true,
                HostEvent::DesktopControl {
                    event:
                        DesktopControlInput::Key {
                            key: RemoteKey::Char('w'),
                            pressed: true,
                        },
                    ..
                } => saw_key = true,
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(saw_pointer && saw_key);

        // 3. Video frame broadcast
        let mut cap = SyntheticTestCapturer::new(160, 90);
        let yuv = cap.next_frame().unwrap();
        host.broadcast_video_frame(
            yuv.frame_id,
            yuv.capture_timestamp_us,
            100,
            yuv.width as u16,
            yuv.height as u16,
            true,
            VideoCodec::RawYuv420pTest,
            &yuv.to_contiguous_bytes(),
        )
        .await;

        tokio::time::timeout(Duration::from_secs(2), frame_rx.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame_rx.borrow().as_ref().unwrap().width, 160);

        // 4. Game audio packet broadcast
        host.broadcast_audio_packet(AudioPacket {
            seq: 1,
            sample_rate: 48_000,
            channels: 2,
            samples: vec![1024, -1024, 2048, -2048],
        })
        .await;
        let recv_audio = tokio::time::timeout(Duration::from_secs(2), audio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(recv_audio.samples, vec![1024, -1024, 2048, -2048]);

        client.disconnect();
        host.shutdown();
    }
}
