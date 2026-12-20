//! User-facing copy for Sharpray (Japanese & English).
//! Kept plain, concise, and free of internal technical jargon.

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
        if let Ok(explicit) = std::env::var("SHARPRAY_LANG")
            && !explicit.trim().is_empty()
        {
            return Self::from_tag(&explicit);
        }
        if let Some(tag) = sys_locale::get_locale() {
            return Self::from_tag(&tag);
        }
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var)
                && !val.trim().is_empty()
            {
                return Self::from_tag(&val);
            }
        }
        Self::En
    }

    pub fn from_tag(tag: &str) -> Self {
        if tag.trim().to_ascii_lowercase().starts_with("ja") {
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

    /// Shows the target language to switch to (standard quiet header switch).
    pub fn switch_language_label(self) -> &'static str {
        match self {
            Self::Ja => "English",
            Self::En => "日本語",
        }
    }

    pub fn mouse_sensitivity_label(self) -> &'static str {
        match self {
            Self::Ja => "マウス感度",
            Self::En => "Sensitivity",
        }
    }

    pub fn key_click_map_label(self) -> &'static str {
        match self {
            Self::Ja => ". / でクリック (F8)",
            Self::En => ". / as click (F8)",
        }
    }

    pub fn tooltip_audio(self) -> &'static str {
        match self {
            Self::Ja => "音声 ON / OFF",
            Self::En => "Toggle audio",
        }
    }

    pub fn tooltip_mouse_keyboard(self) -> &'static str {
        match self {
            Self::Ja => "マウス・キーボード操作 (F9)",
            Self::En => "Mouse & keyboard (F9)",
        }
    }

    pub fn tooltip_settings(self) -> &'static str {
        match self {
            Self::Ja => "設定",
            Self::En => "Settings",
        }
    }

    pub fn tooltip_leave(self) -> &'static str {
        match self {
            Self::Ja => "退出",
            Self::En => "Leave",
        }
    }

    pub fn pointer_lock_hint(self) -> &'static str {
        match self {
            Self::Ja => "F10 でメニュー / ロック解除",
            Self::En => "F10: Menu / Unlock",
        }
    }

    pub fn sharing_badge(self) -> &'static str {
        match self {
            Self::Ja => "● 共有中",
            Self::En => "● Sharing",
        }
    }

    pub fn controller_status(self, controller_name: Option<&str>) -> String {
        match (self, controller_name) {
            (Self::Ja, Some(name)) => format!("コントローラー: {name}"),
            (Self::Ja, None) => "コントローラー未接続".into(),
            (Self::En, Some(name)) => format!("Controller: {name}"),
            (Self::En, None) => "No controller".into(),
        }
    }

    pub fn join_heading(self) -> &'static str {
        match self {
            Self::Ja => "参加する",
            Self::En => "Join",
        }
    }

    pub fn empty_hosts_title(self) -> &'static str {
        match self {
            Self::Ja => "共有中のPCを探しています",
            Self::En => "Looking for shared PCs",
        }
    }

    pub fn empty_hosts_hint(self) -> &'static str {
        match self {
            Self::Ja => "同じネットワーク内で画面共有を開始したPCがここに表示されます",
            Self::En => "PCs sharing their screen on the same network will appear here",
        }
    }

    pub fn players_count(self, active: u8, max: u8) -> String {
        match self {
            Self::Ja => format!("{active}/{max}人"),
            Self::En => format!("{active}/{max} players"),
        }
    }

    pub fn join_button(self) -> &'static str {
        match self {
            Self::Ja => "参加",
            Self::En => "Join",
        }
    }

    pub fn direct_ip_label(self) -> &'static str {
        match self {
            Self::Ja => "アドレスを指定して参加",
            Self::En => "Join by address",
        }
    }

    pub fn manual_addr_placeholder(self) -> &'static str {
        "192.168.0.10:47990"
    }

    pub fn connect_button(self) -> &'static str {
        match self {
            Self::Ja => "接続",
            Self::En => "Connect",
        }
    }

    pub fn share_heading(self) -> &'static str {
        match self {
            Self::Ja => "共有する",
            Self::En => "Share",
        }
    }

    pub fn share_target_label(self) -> &'static str {
        match self {
            Self::Ja => "対象",
            Self::En => "Target",
        }
    }

    pub fn target_full_screen(self) -> &'static str {
        match self {
            Self::Ja => "画面全体",
            Self::En => "Full Screen",
        }
    }

    pub fn target_window(self) -> &'static str {
        match self {
            Self::Ja => "ウィンドウ",
            Self::En => "Window",
        }
    }

    pub fn refresh_windows_button(self) -> &'static str {
        match self {
            Self::Ja => "更新",
            Self::En => "Refresh",
        }
    }

    pub fn no_windows_found(self) -> &'static str {
        match self {
            Self::Ja => "共有できるウィンドウが見つかりません",
            Self::En => "No open windows found",
        }
    }

    pub fn share_game_audio_label(self) -> &'static str {
        match self {
            Self::Ja => "ゲームの音声も共有する",
            Self::En => "Share game audio",
        }
    }

    pub fn quality_label(self) -> &'static str {
        match self {
            Self::Ja => "画質",
            Self::En => "Quality",
        }
    }

    pub fn preset_short_label(self, preset: CapturePreset) -> &'static str {
        let _ = self;
        match preset {
            CapturePreset::Hd720p60 => "720p · 60fps",
            CapturePreset::Fhd1080p60 => "1080p · 60fps",
        }
    }

    pub fn allow_remote_km_label(self) -> &'static str {
        match self {
            Self::Ja => "参加者のマウス・キーボード操作を許可",
            Self::En => "Allow guests to use mouse & keyboard",
        }
    }

    pub fn host_controller_note(self, backend: &VirtualPadBackend) -> Option<String> {
        match (self, backend) {
            (_, VirtualPadBackend::WindowsViGEm | VirtualPadBackend::LinuxUinput) => None,
            (Self::Ja, VirtualPadBackend::MacOsMonitorOnly) => Some(
                "※ macOSでの画面共有は、参加者のコントローラー操作の受け取りには対応していません"
                    .into(),
            ),
            (Self::En, VirtualPadBackend::MacOsMonitorOnly) => {
                Some("Note: macOS hosts cannot receive guest controller input.".into())
            }
            (Self::Ja, VirtualPadBackend::DriverUnavailable(_)) => Some(
                "※ 仮想コントローラーの準備ができていないため、コントローラー操作を受け取れません"
                    .into(),
            ),
            (Self::En, VirtualPadBackend::DriverUnavailable(_)) => {
                Some("Note: Virtual controller driver is not set up on this PC.".into())
            }
        }
    }

    pub fn start_sharing_button(self) -> &'static str {
        match self {
            Self::Ja => "共有を開始",
            Self::En => "Start Sharing",
        }
    }

    pub fn stop_sharing_button(self) -> &'static str {
        match self {
            Self::Ja => "共有を停止",
            Self::En => "Stop Sharing",
        }
    }

    pub fn sharing_address_label(self, lan_ip: &str, port: u16) -> String {
        match self {
            Self::Ja => format!("接続先アドレス: {lan_ip}:{port}"),
            Self::En => format!("Address: {lan_ip}:{port}"),
        }
    }

    pub fn participants_heading(self) -> &'static str {
        match self {
            Self::Ja => "参加中のメンバー",
            Self::En => "Participants",
        }
    }

    pub fn no_participants(self) -> &'static str {
        match self {
            Self::Ja => "まだ参加者はいません",
            Self::En => "Waiting for participants",
        }
    }

    pub fn player_number(self, slot: Option<u8>) -> String {
        match (self, slot) {
            (_, Some(s)) => format!("{}P", s + 1),
            (Self::Ja, None) => "観戦".into(),
            (Self::En, None) => "Viewer".into(),
        }
    }

    pub fn format_notice(self, notice: &UiNotice) -> Option<String> {
        match (self, notice) {
            (_, UiNotice::None) => None,
            (Self::Ja, UiNotice::Connecting(addr)) => Some(format!("{addr} に接続しています…")),
            (Self::En, UiNotice::Connecting(addr)) => Some(format!("Connecting to {addr}…")),
            (Self::Ja, UiNotice::InvalidAddress) => {
                Some("アドレスは「192.168.0.10:47990」の形式で入力してください".into())
            }
            (Self::En, UiNotice::InvalidAddress) => {
                Some("Enter an address like 192.168.0.10:47990".into())
            }
            (Self::Ja, UiNotice::Error(msg)) => Some(msg.clone()),
            (Self::En, UiNotice::Error(msg)) => Some(msg.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiNotice {
    None,
    Connecting(SocketAddr),
    InvalidAddress,
    Error(String),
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
    fn idle_notice_is_hidden() {
        assert_eq!(Locale::Ja.format_notice(&UiNotice::None), None);
        assert!(
            Locale::Ja
                .format_notice(&UiNotice::InvalidAddress)
                .is_some()
        );
    }
}
