//! Internationalization (i18n) for Sharpray.
//!
//! Auto-detects the OS locale at startup (`ja*` -> Japanese, otherwise English)
//! and supports instant zero-restart language switching in the UI.

use std::net::SocketAddr;

use sharpray_capture::CapturePreset;
use sharpray_input::VirtualPadBackend;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    Ja,
    En,
}

impl Locale {
    pub fn detect() -> Self {
        if let Ok(explicit) = std::env::var("SHARPRAY_LANG") {
            if !explicit.trim().is_empty() {
                return Self::from_tag(&explicit);
            }
        }
        if let Some(tag) = sys_locale::get_locale() {
            return Self::from_tag(&tag);
        }
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var) {
                if !val.trim().is_empty() {
                    return Self::from_tag(&val);
                }
            }
        }
        Self::En
    }

    pub fn from_tag(tag: &str) -> Self {
        let lower = tag.trim().to_ascii_lowercase();
        if lower.starts_with("ja") {
            Self::Ja
        } else {
            Self::En
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Ja => Self::En,
            Self::En => Self::Ja,
        }
    }

    pub fn toggle_button_label(self) -> &'static str {
        match self {
            Self::Ja => "言語: 日本語",
            Self::En => "Lang: EN",
        }
    }

    pub fn app_subtitle(self) -> &'static str {
        match self {
            Self::Ja => "LAN内 ゲーム画面・コントローラー・マウス/キーボード共有",
            Self::En => "LAN Game Screen, Controller & Mouse/Keyboard Sharing",
        }
    }

    pub fn swapchain_label(self, mode: &str) -> String {
        match self {
            Self::Ja => format!("描画モード: {mode}"),
            Self::En => format!("Display Mode: {mode}"),
        }
    }

    pub fn join_section_title(self) -> &'static str {
        match self {
            Self::Ja => "LAN内のホストに接続",
            Self::En => "Connect to LAN Host",
        }
    }

    pub fn join_section_subtitle(self) -> &'static str {
        match self {
            Self::Ja => "ワンクリック接続（PIN認証なし）",
            Self::En => "One-click connection (no PIN required)",
        }
    }

    pub fn mdns_scanning_hint(self) -> &'static str {
        match self {
            Self::Ja => {
                "同じネットワーク内の配信中PCを探しています... 別PCで配信を開始するか、下のIP入力から直接接続できます。"
            }
            Self::En => {
                "Looking for hosts on your LAN... Start hosting on another PC or connect by IP below."
            }
        }
    }

    pub fn virtual_pad_ready_badge(self, supported: bool) -> &'static str {
        match (self, supported) {
            (Self::Ja, true) => "パッド・マウス/キー対応",
            (Self::Ja, false) => "画面・マウス/キー対応",
            (Self::En, true) => "Gamepad + Mouse/Key",
            (Self::En, false) => "Screen + Mouse/Key",
        }
    }

    pub fn players_count(self, active: u8, max: u8) -> String {
        match self {
            Self::Ja => format!("参加 {active}/{max}人"),
            Self::En => format!("Players {active}/{max}"),
        }
    }

    pub fn connect_button(self) -> &'static str {
        match self {
            Self::Ja => "接続",
            Self::En => "Connect",
        }
    }

    pub fn direct_connect_button(self) -> &'static str {
        match self {
            Self::Ja => "IP指定で接続",
            Self::En => "Direct Connect",
        }
    }

    pub fn manual_addr_placeholder(self) -> &'static str {
        match self {
            Self::Ja => "ホスト IP:Port (例: 192.168.1.10:47990)",
            Self::En => "Host IP:Port (e.g. 192.168.1.10:47990)",
        }
    }

    pub fn host_section_title(self) -> &'static str {
        match self {
            Self::Ja => "このPCから配信（ホスト）",
            Self::En => "Host This PC",
        }
    }

    pub fn preset_label(self, preset: CapturePreset, selected: bool) -> String {
        let base = match preset {
            CapturePreset::Hd720p60 => "720p 60fps",
            CapturePreset::Fhd1080p60 => "1080p 60fps",
        };
        if selected {
            format!("● {base}")
        } else {
            base.to_string()
        }
    }

    pub fn allow_remote_km_button(self, allowed: bool) -> &'static str {
        match (self, allowed) {
            (Self::Ja, true) => "相手のマウス・キー操作: 許可中",
            (Self::Ja, false) => "相手のマウス・キー操作: オフ",
            (Self::En, true) => "Remote Mouse/Key: Allowed",
            (Self::En, false) => "Remote Mouse/Key: Off",
        }
    }

    pub fn virtual_pad_backend_label(self, backend: &VirtualPadBackend) -> String {
        match (self, backend) {
            (Self::Ja, VirtualPadBackend::WindowsViGEm) => {
                "コントローラー受信: Windows ViGEmBus (仮想 Xbox 360 パッド)".into()
            }
            (Self::En, VirtualPadBackend::WindowsViGEm) => {
                "Controller Receiver: Windows ViGEmBus (Virtual Xbox 360 Pad)".into()
            }
            (Self::Ja, VirtualPadBackend::LinuxUinput) => {
                "コントローラー受信: Linux uinput (/dev/uinput 仮想パッド)".into()
            }
            (Self::En, VirtualPadBackend::LinuxUinput) => {
                "Controller Receiver: Linux uinput (/dev/uinput Virtual Pad)".into()
            }
            (Self::Ja, VirtualPadBackend::MacOsMonitorOnly) => {
                "コントローラー受信: macOS ホスト非対応（画面配信＋マウス/キー操作は利用可能）"
                    .into()
            }
            (Self::En, VirtualPadBackend::MacOsMonitorOnly) => {
                "Controller Receiver: N/A on macOS host (Screen + Mouse/Key available)".into()
            }
            (Self::Ja, VirtualPadBackend::DriverUnavailable(err)) => {
                format!("コントローラー受信ドライバ未検出: {err}")
            }
            (Self::En, VirtualPadBackend::DriverUnavailable(err)) => {
                format!("Controller driver unavailable: {err}")
            }
        }
    }

    pub fn hosting_active_on(self, addr: SocketAddr, codec_note: &str) -> String {
        match self {
            Self::Ja => format!("配信中 (UDP {addr} • {codec_note})"),
            Self::En => format!("Hosting on UDP {addr} ({codec_note})"),
        }
    }

    pub fn not_hosting(self) -> &'static str {
        match self {
            Self::Ja => "配信停止中",
            Self::En => "Not hosting",
        }
    }

    pub fn start_hosting_button(self) -> &'static str {
        match self {
            Self::Ja => "配信を開始",
            Self::En => "Start Hosting",
        }
    }

    pub fn stop_hosting_button(self) -> &'static str {
        match self {
            Self::Ja => "配信を停止",
            Self::En => "Stop Hosting",
        }
    }

    pub fn connected_players_heading(self) -> &'static str {
        match self {
            Self::Ja => "接続中のゲスト＆入力モニター",
            Self::En => "Connected Guests & Input Monitor",
        }
    }

    pub fn no_clients_connected(self) -> &'static str {
        match self {
            Self::Ja => "まだ誰も接続していません。",
            Self::En => "No guests connected yet.",
        }
    }

    pub fn waiting_for_input(self) -> &'static str {
        match self {
            Self::Ja => "入力待機中...",
            Self::En => "Waiting for input...",
        }
    }

    pub fn input_prefix(self, summary: &str) -> String {
        match self {
            Self::Ja => format!("入力: {summary}"),
            Self::En => format!("Input: {summary}"),
        }
    }

    pub fn player_slot_badge(self, slot: Option<u8>, host_virtual_pad: bool) -> String {
        match (self, slot, host_virtual_pad) {
            (_, Some(s), true) => format!("Player {}", s + 1),
            (Self::Ja, Some(s), false) => format!("Slot {} (パッドはモニターのみ)", s + 1),
            (Self::En, Some(s), false) => format!("Slot {} (Pad Monitor Only)", s + 1),
            (Self::Ja, None, _) => "視聴".into(),
            (Self::En, None, _) => "Viewer".into(),
        }
    }

    pub fn local_gamepad_footer(self, controller_name: Option<&str>, summary: &str) -> String {
        match (self, controller_name) {
            (Self::Ja, Some(name)) => format!("手元のパッド: {name}  |  {summary}"),
            (Self::Ja, None) => format!("手元のパッド: 未接続  |  {summary}"),
            (Self::En, Some(name)) => format!("Local Gamepad: {name}  |  {summary}"),
            (Self::En, None) => format!("Local Gamepad: Not connected  |  {summary}"),
        }
    }

    pub fn hud_show_button(self) -> &'static str {
        match self {
            Self::Ja => "メニュー (F10)",
            Self::En => "Menu (F10)",
        }
    }

    pub fn hud_hide_button(self) -> &'static str {
        match self {
            Self::Ja => "隠す (F10)",
            Self::En => "Hide (F10)",
        }
    }

    pub fn hud_km_toggle_button(self, enabled: bool) -> &'static str {
        match (self, enabled) {
            (Self::Ja, true) => "マウス・キー送信: ON (F9)",
            (Self::Ja, false) => "マウス・キー送信: OFF (F9)",
            (Self::En, true) => "Mouse/Key: ON (F9)",
            (Self::En, false) => "Mouse/Key: OFF (F9)",
        }
    }

    pub fn disconnect_button(self) -> &'static str {
        match self {
            Self::Ja => "切断",
            Self::En => "Disconnect",
        }
    }

    pub fn hud_telemetry_line(
        self,
        fps: f32,
        rtt_ms: f32,
        enc_ms: f32,
        dec_ms: f32,
        dropped: u64,
    ) -> String {
        match self {
            Self::Ja => format!(
                "FPS: {fps:.1}   通信RTT: {rtt_ms:.1} ms   エンコード: {enc_ms:.1} ms   デコード: {dec_ms:.1} ms   欠落: {dropped}"
            ),
            Self::En => format!(
                "FPS: {fps:.1}   RTT: {rtt_ms:.1} ms   Encode: {enc_ms:.1} ms   Decode: {dec_ms:.1} ms   Dropped: {dropped}"
            ),
        }
    }

    pub fn hud_pad_line(self, controller_name: Option<&str>, summary: &str) -> String {
        match self {
            Self::Ja => format!(
                "パッド ({}) : {summary}",
                controller_name.unwrap_or("未接続")
            ),
            Self::En => format!(
                "Pad ({}) : {summary}",
                controller_name.unwrap_or("None")
            ),
        }
    }

    pub fn format_status(self, banner: &StatusBanner) -> String {
        match (self, banner) {
            (Self::Ja, StatusBanner::Ready) => {
                "準備完了 — 左の一覧から接続するか、右から配信を開始できます。".into()
            }
            (Self::En, StatusBanner::Ready) => {
                "Ready — connect to a host on the left or start hosting on the right.".into()
            }
            (Self::Ja, StatusBanner::HostingLive { port }) => {
                format!("UDP {port} で配信中（LAN内に自動公開中）")
            }
            (Self::En, StatusBanner::HostingLive { port }) => {
                format!("Hosting on UDP {port} (visible on LAN)")
            }
            (Self::Ja, StatusBanner::StoppedHosting) => "配信を停止しました。".into(),
            (Self::En, StatusBanner::StoppedHosting) => "Stopped hosting.".into(),
            (Self::Ja, StatusBanner::HostBindFailed(err)) => format!("配信開始エラー: {err}"),
            (Self::En, StatusBanner::HostBindFailed(err)) => format!("Failed to start host: {err}"),
            (Self::Ja, StatusBanner::InvalidAddress { input, err }) => {
                format!("IP:Port の形式が正しくありません '{input}': {err}")
            }
            (Self::En, StatusBanner::InvalidAddress { input, err }) => {
                format!("Invalid IP:Port '{input}': {err}")
            }
            (Self::Ja, StatusBanner::Connecting(addr)) => format!("{addr} に接続中..."),
            (Self::En, StatusBanner::Connecting(addr)) => format!("Connecting to {addr}..."),
            (Self::Ja, StatusBanner::ConnectionFailed(err)) => format!("接続失敗: {err}"),
            (Self::En, StatusBanner::ConnectionFailed(err)) => {
                format!("Connection failed: {err}")
            }
            (Self::Ja, StatusBanner::ClientJoined { name, addr }) => {
                format!("{name} が参加しました ({addr})")
            }
            (Self::En, StatusBanner::ClientJoined { name, addr }) => {
                format!("{name} joined ({addr})")
            }
            (Self::Ja, StatusBanner::Disconnected) => "切断しました。".into(),
            (Self::En, StatusBanner::Disconnected) => "Disconnected.".into(),
            (Self::Ja, StatusBanner::StreamEnded(reason)) => {
                format!("配信が終了しました: {reason}")
            }
            (Self::En, StatusBanner::StreamEnded(reason)) => {
                format!("Stream ended: {reason}")
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum StatusBanner {
    Ready,
    HostingLive { port: u16 },
    StoppedHosting,
    HostBindFailed(String),
    InvalidAddress { input: String, err: String },
    Connecting(SocketAddr),
    ConnectionFailed(String),
    ClientJoined { name: String, addr: SocketAddr },
    Disconnected,
    StreamEnded(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_tag_parsing_and_toggle() {
        assert_eq!(Locale::from_tag("ja-JP"), Locale::Ja);
        assert_eq!(Locale::from_tag("ja_JP.UTF-8"), Locale::Ja);
        assert_eq!(Locale::from_tag("en-US"), Locale::En);
        assert_eq!(Locale::Ja.toggle(), Locale::En);
    }

    #[test]
    fn status_banner_switches_language_dynamically() {
        let banner = StatusBanner::HostingLive { port: 47990 };
        assert!(Locale::Ja.format_status(&banner).contains("47990"));
        assert!(Locale::Ja.format_status(&banner).contains("配信中"));
        assert!(Locale::En.format_status(&banner).contains("Hosting"));
    }
}
