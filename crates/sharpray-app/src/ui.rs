//! Product UI views for Sharpray.
//!
//! Designed around two clear user tasks—Joining a friend's game or Sharing your own—
//! with clear button hierarchy, live window/screen switching, and zero internal technical noise.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use iced_core::alignment::Horizontal;
use iced_core::text::Wrapping;
use iced_core::{Alignment, Background, Border, Color, Element, Length, Theme};
use iced_wgpu::Renderer;
use iced_widget::{
    button, column, container, row, rule, scrollable, space, text, text_input, toggler,
};
use sharpray_capture::{CapturePreset, CaptureTarget, ShareableWindow};
use sharpray_discovery::DiscoveredHost;
use sharpray_input::VirtualPadBackend;
use sharpray_net::{ClientTelemetry, ConnectedClientInfo};
use sharpray_protocol::DEFAULT_QUIC_PORT;

use crate::i18n::{Locale, UiNotice};

pub type UiElement<'a> = Element<'a, Message, Theme, Renderer>;

/// Top-left safe zone where clicks interact with the overlay bar instead of forwarding to the host.
pub const HUD_SAFE_RECT_WIDTH: f32 = 980.0;
pub const HUD_SAFE_RECT_HEIGHT: f32 = 72.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareSourceMode {
    FullScreen,
    Window,
}

#[derive(Debug, Clone)]
pub enum Message {
    ToggleLanguage,
    SelectShareSourceMode(ShareSourceMode),
    RefreshWindows,
    SelectWindowTarget(u32, String),
    SelectCapturePreset(CapturePreset),
    SetHostShareAudio(bool),
    SetHostAllowMouseKeyboard(bool),
    StartHosting,
    StopHosting,
    ManualAddressChanged(String),
    ConnectManual,
    ConnectDiscovered(SocketAddr),
    DisconnectStream,
    ToggleOverlayHud,
    SetClientPlayAudio(bool),
    SetClientSendMouseKeyboard(bool),
}

#[derive(Debug, Clone)]
pub struct ActiveStreamInfo {
    pub host_name: String,
    pub assigned_player_slot: Option<u8>,
    pub telemetry: ClientTelemetry,
    pub overlay_visible: bool,
    pub play_audio: bool,
    pub send_mouse_keyboard: bool,
}

pub struct AppUiState {
    pub locale: Locale,
    pub machine_name: String,
    pub local_lan_ip: String,
    pub notice: UiNotice,

    // Discovery & Client
    pub discovered_hosts: BTreeMap<String, DiscoveredHost>,
    pub manual_addr_input: String,
    pub active_stream: Option<ActiveStreamInfo>,

    // Local Physical Controller
    pub local_controller_name: Option<String>,

    // Host State
    pub share_source_mode: ShareSourceMode,
    pub available_windows: Vec<ShareableWindow>,
    pub capture_target: CaptureTarget,
    pub capture_preset: CapturePreset,
    pub host_share_audio: bool,
    pub host_allow_mouse_keyboard: bool,
    pub hosting_addr: Option<SocketAddr>,
    pub virtual_pad_backend: VirtualPadBackend,
    pub connected_clients: BTreeMap<u64, ConnectedClientInfo>,
}

// Neutral dark product palette
const BG_SURFACE: Color = Color::from_rgb(0.102, 0.114, 0.145);
const BG_ELEVATED: Color = Color::from_rgb(0.137, 0.153, 0.192);
const BORDER_SUBTLE: Color = Color::from_rgb(0.20, 0.224, 0.278);
const TEXT_PRIMARY: Color = Color::from_rgb(0.95, 0.96, 0.98);
const TEXT_SECONDARY: Color = Color::from_rgb(0.62, 0.66, 0.73);
const TEXT_MUTED: Color = Color::from_rgb(0.47, 0.51, 0.58);
const ACCENT: Color = Color::from_rgb(0.25, 0.52, 0.96);
const ACCENT_HOVER: Color = Color::from_rgb(0.33, 0.58, 0.98);
const DANGER: Color = Color::from_rgb(0.82, 0.26, 0.28);
const DANGER_HOVER: Color = Color::from_rgb(0.88, 0.33, 0.35);
const SUCCESS_TEXT: Color = Color::from_rgb(0.34, 0.84, 0.58);

impl AppUiState {
    pub fn new(
        locale: Locale,
        machine_name: String,
        local_lan_ip: String,
        virtual_pad_backend: VirtualPadBackend,
    ) -> Self {
        Self {
            locale,
            machine_name,
            local_lan_ip,
            notice: UiNotice::None,
            discovered_hosts: BTreeMap::new(),
            manual_addr_input: format!("127.0.0.1:{DEFAULT_QUIC_PORT}"),
            active_stream: None,
            local_controller_name: None,
            share_source_mode: ShareSourceMode::FullScreen,
            available_windows: Vec::new(),
            capture_target: CaptureTarget::PrimaryDisplay,
            capture_preset: CapturePreset::Hd720p60,
            host_share_audio: true,
            host_allow_mouse_keyboard: true,
            hosting_addr: None,
            virtual_pad_backend,
            connected_clients: BTreeMap::new(),
        }
    }

    pub fn view(&self) -> UiElement<'_> {
        if let Some(stream) = &self.active_stream {
            self.view_stream_overlay(stream)
        } else {
            self.view_lobby()
        }
    }

    fn view_stream_overlay<'a>(&'a self, stream: &'a ActiveStreamInfo) -> UiElement<'a> {
        let tr = self.locale;

        if !stream.overlay_visible {
            return container(
                button(text(tr.hud_menu_chip()).size(12).wrapping(Wrapping::None))
                    .on_press(Message::ToggleOverlayHud)
                    .padding([5, 10])
                    .style(ghost_overlay_button),
            )
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        }

        let player_tag = tr.player_number(stream.assigned_player_slot);
        let mut items = row![
            text(&stream.host_name)
                .size(14)
                .color(TEXT_PRIMARY)
                .wrapping(Wrapping::None),
            container(
                text(player_tag)
                    .size(11)
                    .color(SUCCESS_TEXT)
                    .wrapping(Wrapping::None),
            )
            .padding([2, 7])
            .style(badge_container_style),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        if stream.telemetry.frames_received > 0 {
            let stats = format!(
                "{:.0} fps · {:.0} ms",
                stream.telemetry.video_fps, stream.telemetry.rtt_ms
            );
            items = items.push(
                text(stats)
                    .size(12)
                    .color(TEXT_SECONDARY)
                    .wrapping(Wrapping::None),
            );
        }

        items = items
            .push(
                toggler(stream.play_audio)
                    .label(tr.hud_audio_label())
                    .on_toggle(Message::SetClientPlayAudio)
                    .size(18.0)
                    .text_size(12.0)
                    .text_wrapping(Wrapping::None)
                    .style(switch_toggler_style),
            )
            .push(
                toggler(stream.send_mouse_keyboard)
                    .label(tr.hud_mouse_key_label())
                    .on_toggle(Message::SetClientSendMouseKeyboard)
                    .size(18.0)
                    .text_size(12.0)
                    .text_wrapping(Wrapping::None)
                    .style(switch_toggler_style),
            )
            .push(
                button(
                    text(tr.hud_close_button())
                        .size(12)
                        .wrapping(Wrapping::None),
                )
                .on_press(Message::ToggleOverlayHud)
                .padding([6, 12])
                .style(secondary_button),
            )
            .push(
                button(
                    text(tr.hud_leave_button())
                        .size(12)
                        .wrapping(Wrapping::None),
                )
                .on_press(Message::DisconnectStream)
                .padding([6, 14])
                .style(danger_button),
            );

        let bar = container(items)
            .padding([9, 14])
            .width(Length::Shrink)
            .style(|_theme| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.08, 0.09, 0.12, 0.90))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
                    width: 1.0,
                    radius: 10.0.into(),
                },
                text_color: Some(TEXT_PRIMARY),
                ..Default::default()
            });

        container(bar)
            .padding(14)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_lobby(&self) -> UiElement<'_> {
        let tr = self.locale;

        // Left Card: Join
        let host_list_area: UiElement<'_> = if self.discovered_hosts.is_empty() {
            container(
                column![
                    text(tr.empty_hosts_title()).size(15).color(TEXT_SECONDARY),
                    text(tr.empty_hosts_hint()).size(12).color(TEXT_MUTED),
                ]
                .spacing(6)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Horizontal::Center)
            .align_y(Alignment::Center)
            .into()
        } else {
            let mut list = column![].spacing(8);
            for host in self.discovered_hosts.values() {
                let addr_opt = host.preferred_socket_addr();
                let mut join_btn = button(text(tr.join_button()).size(13).wrapping(Wrapping::None))
                    .padding([7, 16])
                    .style(primary_button);
                if let Some(addr) = addr_opt {
                    join_btn = join_btn.on_press(Message::ConnectDiscovered(addr));
                }

                list = list.push(
                    container(
                        row![
                            column![
                                text(&host.display_name).size(15).color(TEXT_PRIMARY),
                                text(format!(
                                    "{} · {}",
                                    host.os.label(),
                                    tr.players_count(host.active_players, host.max_players)
                                ))
                                .size(12)
                                .color(TEXT_SECONDARY),
                            ]
                            .spacing(2),
                            space::horizontal(),
                            join_btn,
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding([12, 14])
                    .style(elevated_row_style),
                );
            }
            scrollable(list).height(Length::Fill).into()
        };

        let join_card = container(
            column![
                text(tr.join_heading()).size(18).color(TEXT_PRIMARY),
                host_list_area,
                rule::horizontal(1),
                column![
                    text(tr.direct_ip_label()).size(12).color(TEXT_SECONDARY),
                    row![
                        text_input(tr.manual_addr_placeholder(), &self.manual_addr_input)
                            .on_input(Message::ManualAddressChanged)
                            .on_submit(Message::ConnectManual)
                            .padding([8, 10])
                            .size(14),
                        button(text(tr.connect_button()).size(13).wrapping(Wrapping::None))
                            .on_press(Message::ConnectManual)
                            .padding([8, 16])
                            .style(secondary_button),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                ]
                .spacing(6),
            ]
            .spacing(16),
        )
        .padding(22)
        .width(Length::FillPortion(1))
        .height(Length::Fill)
        .style(surface_card_style);

        // Right Card: Share (Full Screen or Specific Window, live-switchable during streaming)
        let target_picker = container(
            row![
                segment_button(
                    tr.target_full_screen(),
                    self.share_source_mode == ShareSourceMode::FullScreen,
                    Message::SelectShareSourceMode(ShareSourceMode::FullScreen),
                ),
                segment_button(
                    tr.target_window(),
                    self.share_source_mode == ShareSourceMode::Window,
                    Message::SelectShareSourceMode(ShareSourceMode::Window),
                ),
            ]
            .spacing(4),
        )
        .padding(3)
        .style(segmented_track_style);

        let mut target_header = row![
            text(tr.share_target_label())
                .size(14)
                .color(TEXT_SECONDARY)
                .wrapping(Wrapping::None),
            space::horizontal(),
            target_picker,
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if self.share_source_mode == ShareSourceMode::Window {
            target_header = target_header.push(
                button(
                    text(tr.refresh_windows_button())
                        .size(12)
                        .wrapping(Wrapping::None),
                )
                .on_press(Message::RefreshWindows)
                .padding([6, 10])
                .style(ghost_button),
            );
        }

        let quality_picker = container(
            row![
                segment_button(
                    tr.preset_short_label(CapturePreset::Hd720p60),
                    self.capture_preset == CapturePreset::Hd720p60,
                    Message::SelectCapturePreset(CapturePreset::Hd720p60),
                ),
                segment_button(
                    tr.preset_short_label(CapturePreset::Fhd1080p60),
                    self.capture_preset == CapturePreset::Fhd1080p60,
                    Message::SelectCapturePreset(CapturePreset::Fhd1080p60),
                ),
            ]
            .spacing(4),
        )
        .padding(3)
        .style(segmented_track_style);

        let mut share_col = column![
            text(tr.share_heading()).size(18).color(TEXT_PRIMARY),
            target_header,
        ]
        .spacing(12);

        if self.share_source_mode == ShareSourceMode::Window {
            let selected_win_id = match &self.capture_target {
                CaptureTarget::Window { id, .. } => Some(*id),
                CaptureTarget::PrimaryDisplay => None,
            };

            let win_picker_box: UiElement<'_> = if self.available_windows.is_empty() {
                container(text(tr.no_windows_found()).size(12).color(TEXT_MUTED))
                    .padding([14, 12])
                    .width(Length::Fill)
                    .style(window_list_container_style)
                    .into()
            } else {
                let mut win_col = column![].spacing(4);
                for win in &self.available_windows {
                    let label = win.display_label();
                    let is_selected = selected_win_id == Some(win.id);
                    win_col = win_col.push(window_choice_button(
                        label.clone(),
                        is_selected,
                        Message::SelectWindowTarget(win.id, label),
                    ));
                }
                container(scrollable(win_col).height(Length::Shrink))
                    .max_height(126.0)
                    .padding(6)
                    .width(Length::Fill)
                    .style(window_list_container_style)
                    .into()
            };

            share_col = share_col.push(win_picker_box);
        }

        share_col = share_col
            .push(
                row![
                    text(tr.quality_label())
                        .size(14)
                        .color(TEXT_SECONDARY)
                        .wrapping(Wrapping::None),
                    space::horizontal(),
                    quality_picker,
                ]
                .align_y(Alignment::Center),
            )
            .push(
                toggler(self.host_share_audio)
                    .label(tr.share_game_audio_label())
                    .on_toggle(Message::SetHostShareAudio)
                    .size(18.0)
                    .text_size(13.0)
                    .style(switch_toggler_style),
            )
            .push(
                toggler(self.host_allow_mouse_keyboard)
                    .label(tr.allow_remote_km_label())
                    .on_toggle(Message::SetHostAllowMouseKeyboard)
                    .size(18.0)
                    .text_size(13.0)
                    .style(switch_toggler_style),
            );

        if let Some(note) = tr.host_controller_note(&self.virtual_pad_backend) {
            share_col = share_col.push(text(note).size(11).color(TEXT_MUTED));
        }

        if let Some(bound) = self.hosting_addr {
            let active_target_desc = match &self.capture_target {
                CaptureTarget::PrimaryDisplay => tr.target_full_screen().to_string(),
                CaptureTarget::Window { label, .. } => label.clone(),
            };

            share_col = share_col
                .push(
                    container(
                        row![
                            column![
                                text(format!("{} · {active_target_desc}", tr.sharing_badge()))
                                    .size(13)
                                    .color(SUCCESS_TEXT),
                                text(tr.sharing_address_label(&self.local_lan_ip, bound.port()))
                                    .size(12)
                                    .color(TEXT_SECONDARY),
                            ]
                            .spacing(2),
                            space::horizontal(),
                            button(
                                text(tr.stop_sharing_button())
                                    .size(13)
                                    .wrapping(Wrapping::None),
                            )
                            .on_press(Message::StopHosting)
                            .padding([8, 16])
                            .style(danger_button),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .padding([10, 12])
                    .style(elevated_row_style),
                )
                .push(rule::horizontal(1))
                .push(
                    text(tr.participants_heading())
                        .size(12)
                        .color(TEXT_SECONDARY),
                );

            if self.connected_clients.is_empty() {
                share_col = share_col.push(
                    container(text(tr.no_participants()).size(12).color(TEXT_MUTED))
                        .padding([4, 0]),
                );
            } else {
                let mut guests = column![].spacing(6);
                for client in self.connected_clients.values() {
                    guests = guests.push(
                        container(
                            row![
                                text(&client.name).size(13).color(TEXT_PRIMARY),
                                space::horizontal(),
                                container(
                                    text(tr.player_number(client.player_slot))
                                        .size(11)
                                        .color(SUCCESS_TEXT)
                                        .wrapping(Wrapping::None),
                                )
                                .padding([2, 8])
                                .style(badge_container_style),
                            ]
                            .align_y(Alignment::Center),
                        )
                        .padding([7, 12])
                        .style(elevated_row_style),
                    );
                }
                share_col = share_col.push(scrollable(guests).height(Length::Fill));
            }
        } else {
            share_col = share_col.push(space::vertical()).push(
                button(
                    container(
                        text(tr.start_sharing_button())
                            .size(15)
                            .wrapping(Wrapping::None),
                    )
                    .width(Length::Fill)
                    .align_x(Horizontal::Center),
                )
                .on_press(Message::StartHosting)
                .padding([11, 18])
                .width(Length::Fill)
                .style(primary_button),
            );
        }

        let share_card = container(share_col)
            .padding(22)
            .width(Length::FillPortion(1))
            .height(Length::Fill)
            .style(surface_card_style);

        let pad_color = if self.local_controller_name.is_some() {
            TEXT_SECONDARY
        } else {
            TEXT_MUTED
        };

        let status_item: UiElement<'_> = if let Some(notice_msg) = tr.format_notice(&self.notice) {
            let is_err = matches!(self.notice, UiNotice::InvalidAddress | UiNotice::Error(_));
            let col = if is_err {
                Color::from_rgb(0.96, 0.56, 0.56)
            } else {
                TEXT_SECONDARY
            };
            text(notice_msg).size(12).color(col).into()
        } else {
            text(tr.controller_status(self.local_controller_name.as_deref()))
                .size(12)
                .color(pad_color)
                .into()
        };

        let bottom_bar = row![
            status_item,
            space::horizontal(),
            button(
                text(tr.switch_language_label())
                    .size(12)
                    .wrapping(Wrapping::None),
            )
            .on_press(Message::ToggleLanguage)
            .padding([4, 10])
            .style(ghost_button),
        ]
        .align_y(Alignment::Center);

        let root_col = column![
            row![join_card, share_card].spacing(18).height(Length::Fill),
            bottom_bar,
        ]
        .spacing(12);

        container(root_col)
            .padding([18, 22])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn window_choice_button<'a>(label: String, selected: bool, on_press: Message) -> UiElement<'a> {
    button(
        row![
            text(if selected { "●" } else { "○" })
                .size(11)
                .color(if selected { ACCENT_HOVER } else { TEXT_MUTED })
                .wrapping(Wrapping::None),
            text(label)
                .size(13)
                .color(if selected {
                    TEXT_PRIMARY
                } else {
                    TEXT_SECONDARY
                })
                .wrapping(Wrapping::None),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .on_press(on_press)
    .padding([6, 10])
    .width(Length::Fill)
    .style(move |_theme, status| {
        if selected {
            button::Style {
                background: Some(Background::Color(Color::from_rgba(0.25, 0.52, 0.96, 0.22))),
                text_color: TEXT_PRIMARY,
                border: Border {
                    color: ACCENT,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }
        } else {
            let bg = match status {
                button::Status::Hovered => {
                    Some(Background::Color(Color::from_rgb(0.16, 0.18, 0.23)))
                }
                _ => None,
            };
            button::Style {
                background: bg,
                text_color: TEXT_SECONDARY,
                border: Border {
                    radius: 6.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        }
    })
    .into()
}

fn window_list_container_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgb(0.075, 0.085, 0.11))),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 8.0.into(),
        },
        text_color: Some(TEXT_SECONDARY),
        ..Default::default()
    }
}

fn switch_toggler_style(_theme: &Theme, status: toggler::Status) -> toggler::Style {
    let (track_bg, track_border, knob_fg) = match status {
        toggler::Status::Active { is_toggled: true } => (ACCENT, ACCENT, Color::WHITE),
        toggler::Status::Hovered { is_toggled: true } => (ACCENT_HOVER, ACCENT_HOVER, Color::WHITE),
        toggler::Status::Active { is_toggled: false } => (
            Color::from_rgb(0.24, 0.27, 0.34),
            Color::from_rgb(0.35, 0.39, 0.48),
            Color::from_rgb(0.92, 0.94, 0.97),
        ),
        toggler::Status::Hovered { is_toggled: false } => (
            Color::from_rgb(0.30, 0.34, 0.42),
            Color::from_rgb(0.42, 0.46, 0.56),
            Color::WHITE,
        ),
        toggler::Status::Disabled { is_toggled } => {
            let bg = if is_toggled {
                Color::from_rgb(0.20, 0.32, 0.52)
            } else {
                Color::from_rgb(0.18, 0.20, 0.25)
            };
            (bg, BORDER_SUBTLE, Color::from_rgb(0.60, 0.63, 0.68))
        }
    };

    toggler::Style {
        background: Background::Color(track_bg),
        background_border_width: 1.0,
        background_border_color: track_border,
        foreground: Background::Color(knob_fg),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: Some(TEXT_PRIMARY),
        border_radius: None,
        padding_ratio: 0.12,
    }
}

fn segment_button<'a>(label: &'a str, selected: bool, on_press: Message) -> UiElement<'a> {
    button(text(label).size(12).wrapping(Wrapping::None))
        .on_press(on_press)
        .padding([5, 12])
        .style(move |_theme, status| {
            if selected {
                button::Style {
                    background: Some(Background::Color(Color::from_rgb(0.22, 0.25, 0.32))),
                    text_color: TEXT_PRIMARY,
                    border: Border {
                        radius: 6.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }
            } else {
                let text_color = match status {
                    button::Status::Hovered => TEXT_PRIMARY,
                    _ => TEXT_SECONDARY,
                };
                button::Style {
                    background: None,
                    text_color,
                    border: Border {
                        radius: 6.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }
            }
        })
        .into()
}

fn primary_button(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => ACCENT_HOVER,
        button::Status::Disabled => Color::from_rgb(0.20, 0.24, 0.32),
        _ => ACCENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn secondary_button(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Color::from_rgb(0.21, 0.24, 0.30),
        _ => Color::from_rgb(0.17, 0.19, 0.24),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

fn danger_button(_theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => DANGER_HOVER,
        _ => DANGER,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn ghost_button(_theme: &Theme, status: button::Status) -> button::Style {
    let (bg, fg) = match status {
        button::Status::Hovered => (
            Some(Background::Color(Color::from_rgb(0.15, 0.17, 0.22))),
            TEXT_PRIMARY,
        ),
        _ => (None, TEXT_SECONDARY),
    };
    button::Style {
        background: bg,
        text_color: fg,
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 7.0.into(),
        },
        ..Default::default()
    }
}

fn ghost_overlay_button(_theme: &Theme, status: button::Status) -> button::Style {
    let alpha = match status {
        button::Status::Hovered => 0.85,
        _ => 0.55,
    };
    button::Style {
        background: Some(Background::Color(Color::from_rgba(0.08, 0.09, 0.12, alpha))),
        text_color: TEXT_PRIMARY,
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            width: 1.0,
            radius: 7.0.into(),
        },
        ..Default::default()
    }
}

fn surface_card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SURFACE)),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 12.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn elevated_row_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_ELEVATED)),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 9.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn segmented_track_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgb(0.075, 0.085, 0.11))),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

fn badge_container_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.20, 0.65, 0.42, 0.16))),
        border: Border {
            color: Color::from_rgba(0.30, 0.80, 0.55, 0.30),
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}
