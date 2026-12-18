//! Wire protocol definitions for Sharpray LAN game screen, gamepad, and keyboard/mouse sharing.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Protocol wire version (accepts >= MIN_COMPATIBLE_PROTOCOL_VERSION since v2 and v3 share control/video layout).
pub const PROTOCOL_VERSION: u16 = 3;
pub const MIN_COMPATIBLE_PROTOCOL_VERSION: u16 = 2;

/// Standard low-latency game audio stream format (48 kHz stereo 16-bit PCM in 5 ms datagrams).
pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u8 = 2;
pub const AUDIO_CHUNK_FRAMES: usize = 240;

/// Default UDP port for QUIC control streams + unreliable datagrams.
pub const DEFAULT_QUIC_PORT: u16 = 47990;

/// mDNS service type advertised on the local network.
pub const MDNS_SERVICE_TYPE: &str = "_sharpray._udp.local.";

/// Maximum safe QUIC datagram payload budget.
/// Kept at 1080 bytes so `29 (VideoFragment header) + 1080 = 1109 bytes` always fits inside
/// QUIC's guaranteed initial 1200-byte MTU (`max_datagram_size() == 1168`) before PMTUD completes.
pub const MAX_VIDEO_FRAGMENT_PAYLOAD: usize = 1080;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("control message serialization error: {0}")]
    ControlCodec(#[from] bincode::Error),
    #[error("datagram packet too short ({0} bytes)")]
    PacketTooShort(usize),
    #[error("unknown datagram packet tag: 0x{0:02x}")]
    UnknownDatagramTag(u8),
    #[error("control frame exceeds maximum size ({0} bytes)")]
    FrameTooLarge(u32),
}

/// Operating system of a Sharpray peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerOs {
    Windows,
    Linux,
    MacOs,
    Other,
}

impl PeerOs {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Other
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Linux => "Linux",
            Self::MacOs => "macOS",
            Self::Other => "Other",
        }
    }

    pub fn supports_virtual_gamepad_natively(self) -> bool {
        matches!(self, Self::Windows | Self::Linux)
    }
}

/// Capabilities advertised by a Sharpray host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCapabilities {
    pub screen_share: bool,
    pub audio_share: bool,
    pub virtual_gamepad: bool,
    pub mouse_keyboard: bool,
    pub max_players: u8,
}

impl HostCapabilities {
    pub fn for_current_os() -> Self {
        let os = PeerOs::current();
        Self {
            screen_share: true,
            audio_share: true,
            virtual_gamepad: os.supports_virtual_gamepad_natively(),
            mouse_keyboard: true,
            max_players: 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    H264,
    Hevc,
    RawYuv420pTest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamConfig {
    pub width: u32,
    pub height: u32,
    pub target_fps: u16,
    pub bitrate_kbps: u32,
    pub codec: VideoCodec,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            target_fps: 60,
            bitrate_kbps: 15_000,
            codec: VideoCodec::H264,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteMouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteKey {
    Char(char),
    Enter,
    Escape,
    Backspace,
    Tab,
    Space,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Shift,
    Control,
    Alt,
    Meta,
    CapsLock,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
}

/// Reliable desktop button/key transitions (sent on control stream so release events never drop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesktopControlInput {
    MouseButton {
        button: RemoteMouseButton,
        pressed: bool,
    },
    Key {
        key: RemoteKey,
        pressed: bool,
    },
}

/// Unreliable high-rate pointer motion & scroll wheel events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerDatagram {
    MoveNormalized { x_norm: u16, y_norm: u16 },
    MoveRelative { dx: i16, dy: i16 },
    Wheel { delta_x: i16, delta_y: i16 },
}

/// Reliable messages sent over QUIC bi-directional control streams (length-prefixed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlMessage {
    Hello {
        protocol_version: u16,
        client_name: String,
        os: PeerOs,
        request_gamepad: bool,
    },
    Welcome {
        host_name: String,
        os: PeerOs,
        capabilities: HostCapabilities,
        stream_config: StreamConfig,
        assigned_player_slot: Option<u8>,
    },
    Reject {
        reason: String,
    },
    UpdateStreamConfig(StreamConfig),
    RequestKeyframe {
        last_frame_id: u64,
    },
    DesktopInput(DesktopControlInput),
    GamepadPlugged {
        connected: bool,
        controller_name: String,
    },
    Ping {
        client_timestamp_us: u64,
    },
    Pong {
        client_timestamp_us: u64,
        host_timestamp_us: u64,
    },
    Disconnect,
}

impl ControlMessage {
    pub const MAX_FRAME_LEN: u32 = 64 * 1024;

    pub fn encode_framed(&self) -> Result<Vec<u8>, ProtocolError> {
        let payload = bincode::serialize(self)?;
        let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
        if len > Self::MAX_FRAME_LEN {
            return Err(ProtocolError::FrameTooLarge(len));
        }
        let mut out = Vec::with_capacity(4 + payload.len());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    pub fn decode_payload(bytes: &[u8]) -> Result<Self, ProtocolError> {
        Ok(bincode::deserialize(bytes)?)
    }
}

/// Standard XInput-style button bitmask flags for cross-platform controller normalization.
pub mod buttons {
    pub const SOUTH: u16 = 1 << 0;
    pub const EAST: u16 = 1 << 1;
    pub const WEST: u16 = 1 << 2;
    pub const NORTH: u16 = 1 << 3;
    pub const LEFT_BUMPER: u16 = 1 << 4;
    pub const RIGHT_BUMPER: u16 = 1 << 5;
    pub const SELECT: u16 = 1 << 6;
    pub const START: u16 = 1 << 7;
    pub const GUIDE: u16 = 1 << 8;
    pub const LEFT_THUMB: u16 = 1 << 9;
    pub const RIGHT_THUMB: u16 = 1 << 10;
    pub const DPAD_UP: u16 = 1 << 11;
    pub const DPAD_DOWN: u16 = 1 << 12;
    pub const DPAD_LEFT: u16 = 1 << 13;
    pub const DPAD_RIGHT: u16 = 1 << 14;
}

/// Normalized gamepad snapshot sent at 120–250Hz via QUIC unreliable datagrams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GamepadState {
    pub seq: u32,
    pub client_timestamp_us: u64,
    pub buttons: u16,
    pub left_stick_x: i16,
    pub left_stick_y: i16,
    pub right_stick_x: i16,
    pub right_stick_y: i16,
    pub left_trigger: u8,
    pub right_trigger: u8,
}

impl GamepadState {
    pub const WIRE_LEN: usize = 24;

    pub fn is_pressed(&self, mask: u16) -> bool {
        (self.buttons & mask) != 0
    }
}

/// Rumble feedback sent from Host virtual controller back to Client physical controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GamepadRumble {
    pub player_slot: u8,
    pub large_motor: u8,
    pub small_motor: u8,
    pub duration_ms: u16,
}

/// Video fragment header carried inside an unreliable QUIC datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFragment {
    pub frame_id: u64,
    pub capture_timestamp_us: u64,
    pub encode_duration_us: u16,
    pub width: u16,
    pub height: u16,
    pub fragment_index: u16,
    pub fragment_count: u16,
    pub is_keyframe: bool,
    pub codec: VideoCodec,
    pub payload: Vec<u8>,
}

/// Uncompressed low-latency 5ms game audio packet carried inside an unreliable QUIC datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPacket {
    pub seq: u32,
    pub sample_rate: u32,
    pub channels: u8,
    /// Interleaved 16-bit signed PCM samples (`[L0, R0, L1, R1, ...]`).
    pub samples: Vec<i16>,
}

/// Unreliable real-time datagram multiplexed over a single QUIC connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatagramPacket {
    Gamepad(GamepadState),
    Rumble(GamepadRumble),
    Video(VideoFragment),
    Pointer(PointerDatagram),
    Audio(AudioPacket),
}

const TAG_GAMEPAD: u8 = 0x01;
const TAG_RUMBLE: u8 = 0x02;
const TAG_VIDEO: u8 = 0x03;
const TAG_POINTER_MOVE: u8 = 0x04;
const TAG_POINTER_WHEEL: u8 = 0x05;
const TAG_POINTER_REL: u8 = 0x06;
const TAG_AUDIO: u8 = 0x07;

impl DatagramPacket {
    /// Fast hand-packed little-endian encoding to avoid allocations/overhead on 250Hz input & video packets.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Gamepad(g) => {
                let mut buf = Vec::with_capacity(1 + GamepadState::WIRE_LEN);
                buf.push(TAG_GAMEPAD);
                buf.extend_from_slice(&g.seq.to_le_bytes());
                buf.extend_from_slice(&g.client_timestamp_us.to_le_bytes());
                buf.extend_from_slice(&g.buttons.to_le_bytes());
                buf.extend_from_slice(&g.left_stick_x.to_le_bytes());
                buf.extend_from_slice(&g.left_stick_y.to_le_bytes());
                buf.extend_from_slice(&g.right_stick_x.to_le_bytes());
                buf.extend_from_slice(&g.right_stick_y.to_le_bytes());
                buf.push(g.left_trigger);
                buf.push(g.right_trigger);
                buf
            }
            Self::Rumble(r) => {
                let mut buf = Vec::with_capacity(6);
                buf.push(TAG_RUMBLE);
                buf.push(r.player_slot);
                buf.push(r.large_motor);
                buf.push(r.small_motor);
                buf.extend_from_slice(&r.duration_ms.to_le_bytes());
                buf
            }
            Self::Video(v) => {
                let mut buf = Vec::with_capacity(29 + v.payload.len());
                buf.push(TAG_VIDEO);
                buf.extend_from_slice(&v.frame_id.to_le_bytes());
                buf.extend_from_slice(&v.capture_timestamp_us.to_le_bytes());
                buf.extend_from_slice(&v.encode_duration_us.to_le_bytes());
                buf.extend_from_slice(&v.width.to_le_bytes());
                buf.extend_from_slice(&v.height.to_le_bytes());
                buf.extend_from_slice(&v.fragment_index.to_le_bytes());
                buf.extend_from_slice(&v.fragment_count.to_le_bytes());
                buf.push(u8::from(v.is_keyframe));
                let codec_byte = match v.codec {
                    VideoCodec::H264 => 0,
                    VideoCodec::Hevc => 1,
                    VideoCodec::RawYuv420pTest => 2,
                };
                buf.push(codec_byte);
                buf.extend_from_slice(&v.payload);
                buf
            }
            Self::Pointer(PointerDatagram::MoveNormalized { x_norm, y_norm }) => {
                let mut buf = Vec::with_capacity(5);
                buf.push(TAG_POINTER_MOVE);
                buf.extend_from_slice(&x_norm.to_le_bytes());
                buf.extend_from_slice(&y_norm.to_le_bytes());
                buf
            }
            Self::Pointer(PointerDatagram::MoveRelative { dx, dy }) => {
                let mut buf = Vec::with_capacity(5);
                buf.push(TAG_POINTER_REL);
                buf.extend_from_slice(&dx.to_le_bytes());
                buf.extend_from_slice(&dy.to_le_bytes());
                buf
            }
            Self::Pointer(PointerDatagram::Wheel { delta_x, delta_y }) => {
                let mut buf = Vec::with_capacity(5);
                buf.push(TAG_POINTER_WHEEL);
                buf.extend_from_slice(&delta_x.to_le_bytes());
                buf.extend_from_slice(&delta_y.to_le_bytes());
                buf
            }
            Self::Audio(a) => {
                let count = u16::try_from(a.samples.len()).unwrap_or(u16::MAX);
                let take_len = usize::from(count);
                let mut buf = Vec::with_capacity(12 + take_len * 2);
                buf.push(TAG_AUDIO);
                buf.extend_from_slice(&a.seq.to_le_bytes());
                buf.extend_from_slice(&a.sample_rate.to_le_bytes());
                buf.push(a.channels);
                buf.extend_from_slice(&count.to_le_bytes());
                for &sample in &a.samples[..take_len] {
                    buf.extend_from_slice(&sample.to_le_bytes());
                }
                buf
            }
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let Some((&tag, rest)) = bytes.split_first() else {
            return Err(ProtocolError::PacketTooShort(0));
        };
        match tag {
            TAG_GAMEPAD => {
                if rest.len() < GamepadState::WIRE_LEN {
                    return Err(ProtocolError::PacketTooShort(bytes.len()));
                }
                Ok(Self::Gamepad(GamepadState {
                    seq: u32::from_le_bytes(rest[0..4].try_into().unwrap()),
                    client_timestamp_us: u64::from_le_bytes(rest[4..12].try_into().unwrap()),
                    buttons: u16::from_le_bytes(rest[12..14].try_into().unwrap()),
                    left_stick_x: i16::from_le_bytes(rest[14..16].try_into().unwrap()),
                    left_stick_y: i16::from_le_bytes(rest[16..18].try_into().unwrap()),
                    right_stick_x: i16::from_le_bytes(rest[18..20].try_into().unwrap()),
                    right_stick_y: i16::from_le_bytes(rest[20..22].try_into().unwrap()),
                    left_trigger: rest[22],
                    right_trigger: rest[23],
                }))
            }
            TAG_RUMBLE => {
                if rest.len() < 5 {
                    return Err(ProtocolError::PacketTooShort(bytes.len()));
                }
                Ok(Self::Rumble(GamepadRumble {
                    player_slot: rest[0],
                    large_motor: rest[1],
                    small_motor: rest[2],
                    duration_ms: u16::from_le_bytes(rest[3..5].try_into().unwrap()),
                }))
            }
            TAG_VIDEO => {
                if rest.len() < 28 {
                    return Err(ProtocolError::PacketTooShort(bytes.len()));
                }
                let codec = match rest[27] {
                    0 => VideoCodec::H264,
                    1 => VideoCodec::Hevc,
                    _ => VideoCodec::RawYuv420pTest,
                };
                Ok(Self::Video(VideoFragment {
                    frame_id: u64::from_le_bytes(rest[0..8].try_into().unwrap()),
                    capture_timestamp_us: u64::from_le_bytes(rest[8..16].try_into().unwrap()),
                    encode_duration_us: u16::from_le_bytes(rest[16..18].try_into().unwrap()),
                    width: u16::from_le_bytes(rest[18..20].try_into().unwrap()),
                    height: u16::from_le_bytes(rest[20..22].try_into().unwrap()),
                    fragment_index: u16::from_le_bytes(rest[22..24].try_into().unwrap()),
                    fragment_count: u16::from_le_bytes(rest[24..26].try_into().unwrap()),
                    is_keyframe: rest[26] != 0,
                    codec,
                    payload: rest[28..].to_vec(),
                }))
            }
            TAG_POINTER_MOVE => {
                if rest.len() < 4 {
                    return Err(ProtocolError::PacketTooShort(bytes.len()));
                }
                Ok(Self::Pointer(PointerDatagram::MoveNormalized {
                    x_norm: u16::from_le_bytes(rest[0..2].try_into().unwrap()),
                    y_norm: u16::from_le_bytes(rest[2..4].try_into().unwrap()),
                }))
            }
            TAG_POINTER_WHEEL => {
                if rest.len() < 4 {
                    return Err(ProtocolError::PacketTooShort(bytes.len()));
                }
                Ok(Self::Pointer(PointerDatagram::Wheel {
                    delta_x: i16::from_le_bytes(rest[0..2].try_into().unwrap()),
                    delta_y: i16::from_le_bytes(rest[2..4].try_into().unwrap()),
                }))
            }
            TAG_POINTER_REL => {
                if rest.len() < 4 {
                    return Err(ProtocolError::PacketTooShort(bytes.len()));
                }
                Ok(Self::Pointer(PointerDatagram::MoveRelative {
                    dx: i16::from_le_bytes(rest[0..2].try_into().unwrap()),
                    dy: i16::from_le_bytes(rest[2..4].try_into().unwrap()),
                }))
            }
            TAG_AUDIO => {
                if rest.len() < 11 {
                    return Err(ProtocolError::PacketTooShort(bytes.len()));
                }
                let seq = u32::from_le_bytes(rest[0..4].try_into().unwrap());
                let sample_rate = u32::from_le_bytes(rest[4..8].try_into().unwrap());
                let channels = rest[8];
                let count = usize::from(u16::from_le_bytes(rest[9..11].try_into().unwrap()));
                let pcm_bytes = &rest[11..];
                if pcm_bytes.len() < count * 2 {
                    return Err(ProtocolError::PacketTooShort(bytes.len()));
                }
                let mut samples = Vec::with_capacity(count);
                for &chunk in pcm_bytes[..count * 2].as_chunks::<2>().0 {
                    samples.push(i16::from_le_bytes(chunk));
                }
                Ok(Self::Audio(AudioPacket {
                    seq,
                    sample_rate,
                    channels,
                    samples,
                }))
            }
            other => Err(ProtocolError::UnknownDatagramTag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamepad_and_pointer_datagram_roundtrip() {
        let pkt = DatagramPacket::Gamepad(GamepadState {
            seq: 42,
            client_timestamp_us: 123_456_789,
            buttons: buttons::SOUTH | buttons::DPAD_RIGHT,
            left_stick_x: -16384,
            left_stick_y: 32767,
            right_stick_x: 512,
            right_stick_y: -1024,
            left_trigger: 120,
            right_trigger: 255,
        });
        let encoded = pkt.encode();
        assert_eq!(encoded.len(), 1 + GamepadState::WIRE_LEN);
        assert_eq!(pkt, DatagramPacket::decode(&encoded).unwrap());

        let ptr = DatagramPacket::Pointer(PointerDatagram::MoveNormalized {
            x_norm: 32768,
            y_norm: 16384,
        });
        assert_eq!(ptr, DatagramPacket::decode(&ptr.encode()).unwrap());

        let rel = DatagramPacket::Pointer(PointerDatagram::MoveRelative { dx: -45, dy: 18 });
        assert_eq!(rel, DatagramPacket::decode(&rel.encode()).unwrap());
    }

    #[test]
    fn video_fragment_roundtrip() {
        let pkt = DatagramPacket::Video(VideoFragment {
            frame_id: 9001,
            capture_timestamp_us: 999_888_777,
            encode_duration_us: 1450,
            width: 1920,
            height: 1080,
            fragment_index: 2,
            fragment_count: 8,
            is_keyframe: true,
            codec: VideoCodec::H264,
            payload: vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x64],
        });
        let encoded = pkt.encode();
        let decoded = DatagramPacket::decode(&encoded).expect("decode video fragment");
        assert_eq!(pkt, decoded);
    }

    #[test]
    fn control_message_roundtrip() {
        let msg = ControlMessage::DesktopInput(DesktopControlInput::Key {
            key: RemoteKey::Char('w'),
            pressed: true,
        });
        let framed = msg.encode_framed().expect("encode control");
        let len = u32::from_le_bytes(framed[0..4].try_into().unwrap()) as usize;
        assert_eq!(len, framed.len() - 4);
        let decoded = ControlMessage::decode_payload(&framed[4..]).expect("decode control");
        assert_eq!(msg, decoded);
    }

    #[test]
    fn audio_datagram_roundtrip() {
        let samples: Vec<i16> = (0..480).map(|i| (i as i16 - 240) * 64).collect();
        let pkt = DatagramPacket::Audio(AudioPacket {
            seq: 77,
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: AUDIO_CHANNELS,
            samples,
        });
        let encoded = pkt.encode();
        assert_eq!(encoded.len(), 12 + 480 * 2);
        assert_eq!(pkt, DatagramPacket::decode(&encoded).unwrap());
    }
}
