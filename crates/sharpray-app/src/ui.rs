//! Product UI views for Sharpray.
//!
//! Designed around two clear user tasks—Joining a friend's game or Sharing your own—
//! with clear button hierarchy, live window/screen switching, and zero internal technical noise.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use iced_core::alignment::Horizontal;
use iced_core::text::Wrapping;
use iced_core::{Alignment, Background, Border, Color, Element, Font, Length, Padding, Theme};
use iced_wgpu::Renderer;
use iced_widget::{
    button, column, container, row, rule, scrollable, slider, space, text, text_input, toggler,
    tooltip,
};
use lucide_icons::Icon as LucideIcon;
use sharpray_capture::{CapturePreset, CaptureTarget, ShareableWindow};
use sharpray_discovery::DiscoveredHost;
use sharpray_input::VirtualPadBackend;
use sharpray_net::{ClientTelemetry, ConnectedClientInfo};
use sharpray_protocol::DEFAULT_QUIC_PORT;

use crate::i18n::{Locale, UiNotice};

pub type UiElement<'a> = Element<'a, Message, Theme, Renderer>;

const LUCIDE_FONT: Font = Font::with_name("lucide");

/// Height of the integrated borderless titlebar strip (also used for the streaming HUD).
pub const TITLEBAR_HEIGHT: f32 = 38.0;
#[cfg(not(target_os = "macos"))]
pub const CAPTION_BUTTONS_WIDTH: f32 = 138.0;
/// Width of the right-aligned interactive HUD controls in the streaming titlebar.
#[cfg(not(target_os = "macos"))]
pub const STREAM_HUD_RIGHT_CONTROLS_WIDTH: f32 = 192.0;
pub const SETTINGS_POPOVER_WIDTH: f32 = 256.0;
pub const SETTINGS_POPOVER_HEIGHT: f32 = 114.0;
pub const SETTINGS_POPOVER_TOP_GAP: f32 = 8.0;
pub const SETTINGS_POPOVER_RIGHT_MARGIN: f32 = 12.0;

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
    ToggleSettingsPopover,
    SetClientPlayAudio(bool),
    SetClientSendMouseKeyboard(bool),
    SetMouseSensitivity(f32),
    SetKeyClickMap(bool),
    #[cfg(not(target_os = "macos"))]
    WindowMinimize,
    #[cfg(not(target_os = "macos"))]
    WindowToggleMaximize,
    #[cfg(not(target_os = "macos"))]
    WindowClose,
}

#[derive(Debug, Clone)]
pub struct ActiveStreamInfo {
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
    pub pointer_locked: bool,
    pub settings_popover_open: bool,
    pub mouse_sensitivity: f32,
    pub key_click_map: bool,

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
            pointer_locked: false,
            settings_popover_open: false,
            mouse_sensitivity: 1.0,
            key_click_map: false,
            local_controller_name: None,
            share_source_mode: ShareSourceMode::FullScreen,
            available_windows: Vec::new(),
            capture_target: CaptureTarget::PrimaryDisplay,
            capture_preset: CapturePreset::Fhd1080p60,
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
        let has_stats = stream.telemetry.frames_received > 0;
        let fps_label = format!("{:.0}fps", stream.telemetry.video_fps);
        let rtt_label = format!("{:.0}ms", stream.telemetry.rtt_ms);

        // While pointer-locked in gameplay, hide the bar chrome/buttons but keep `60fps | 4ms`
        // and a subtle `F10` hint in the top 38px titlebar band.
        if self.pointer_locked {
            let tr = self.locale;
            let pill_style = |_theme: &Theme| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.06, 0.07, 0.10, 0.52))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.10),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            };

            #[cfg(target_os = "macos")]
            let left_pad = 78.0;
            #[cfg(not(target_os = "macos"))]
            let left_pad = 12.0;

            let mut top_row = row![space::horizontal().width(Length::Fixed(left_pad))]
                .height(Length::Fixed(TITLEBAR_HEIGHT))
                .align_y(Alignment::Center);

            if has_stats {
                let stats_pill = container(stream_stats_row(
                    fps_label,
                    rtt_label,
                    Color::from_rgba(0.92, 0.94, 0.98, 0.85),
                ))
                .padding([3, 8])
                .style(pill_style);
                top_row = top_row.push(stats_pill);
            }

            let hint_pill = container(
                text(tr.pointer_lock_hint())
                    .size(11)
                    .color(Color::from_rgba(0.86, 0.89, 0.94, 0.72))
                    .wrapping(Wrapping::None),
            )
            .padding([3, 8])
            .style(pill_style);

            top_row = top_row
                .push(space::horizontal())
                .push(hint_pill)
                .push(space::horizontal().width(Length::Fixed(12.0)));

            return column![top_row, space::vertical()]
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }

        let tr = self.locale;
        let player_tag = tr.player_number(stream.assigned_player_slot);
        let mut left_items = row![
            container(
                text(player_tag)
                    .size(11)
                    .color(SUCCESS_TEXT)
                    .wrapping(Wrapping::None),
            )
            .padding([2, 7])
            .style(badge_container_style),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        if has_stats {
            left_items = left_items.push(stream_stats_row(fps_label, rtt_label, TEXT_SECONDARY));
        }

        let audio_icon = if stream.play_audio {
            LucideIcon::Volume2
        } else {
            LucideIcon::VolumeX
        };
        let audio_btn = button(lucide_icon(
            audio_icon,
            14.0,
            if stream.play_audio {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            },
        ))
        .on_press(Message::SetClientPlayAudio(!stream.play_audio))
        .padding([4, 9])
        .style(move |t, s| titlebar_toggle_button(t, s, stream.play_audio));

        let km_icon = if stream.send_mouse_keyboard {
            LucideIcon::MousePointer2
        } else {
            LucideIcon::MousePointerBan
        };
        let km_color = if stream.send_mouse_keyboard {
            TEXT_PRIMARY
        } else {
            TEXT_MUTED
        };
        let km_btn = button(
            row![
                lucide_icon(km_icon, 13.0, km_color),
                text("F9").size(11).color(km_color).wrapping(Wrapping::None),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .on_press(Message::SetClientSendMouseKeyboard(
            !stream.send_mouse_keyboard,
        ))
        .padding([4, 9])
        .style(move |t, s| titlebar_toggle_button(t, s, stream.send_mouse_keyboard));

        let settings_btn = button(lucide_icon(
            LucideIcon::SlidersHorizontal,
            14.0,
            if self.settings_popover_open {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            },
        ))
        .on_press(Message::ToggleSettingsPopover)
        .padding([4, 9])
        .style(move |t, s| titlebar_toggle_button(t, s, self.settings_popover_open));

        let leave_btn = button(lucide_icon(LucideIcon::LogOut, 14.0, Color::WHITE))
            .on_press(Message::DisconnectStream)
            .padding([4, 9])
            .style(danger_button);

        let right_controls = row![
            titlebar_tooltip(audio_btn, tr.tooltip_audio()),
            titlebar_tooltip(km_btn, tr.tooltip_mouse_keyboard()),
            titlebar_tooltip(settings_btn, tr.tooltip_settings()),
            titlebar_tooltip(leave_btn, tr.tooltip_leave()),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        #[cfg(target_os = "macos")]
        let bar_row = row![
            space::horizontal().width(Length::Fixed(78.0)),
            left_items,
            space::horizontal(),
            right_controls,
            space::horizontal().width(Length::Fixed(10.0)),
        ]
        .align_y(Alignment::Center);

        #[cfg(not(target_os = "macos"))]
        let bar_row = row![
            space::horizontal().width(Length::Fixed(12.0)),
            left_items,
            space::horizontal(),
            right_controls,
            space::horizontal().width(Length::Fixed(8.0)),
            window_caption_controls(),
        ]
        .align_y(Alignment::Center);

        let titlebar = container(bar_row)
            .width(Length::Fill)
            .height(Length::Fixed(TITLEBAR_HEIGHT))
            .align_y(iced_core::alignment::Vertical::Center)
            .style(|_theme| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.06, 0.07, 0.10, 0.86))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.10),
                    width: 0.0,
                    radius: 0.0.into(),
                },
                text_color: Some(TEXT_PRIMARY),
                ..Default::default()
            });

        if self.settings_popover_open {
            let mut header_row = row![
                lucide_icon(LucideIcon::MousePointer2, 12.0, TEXT_SECONDARY),
                text(tr.mouse_sensitivity_label())
                    .size(12)
                    .color(TEXT_SECONDARY)
                    .wrapping(Wrapping::None),
                space::horizontal(),
                text(format!("{:.2}x", self.mouse_sensitivity))
                    .size(12)
                    .color(TEXT_PRIMARY)
                    .wrapping(Wrapping::None),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            if (self.mouse_sensitivity - 1.0).abs() > 0.01 {
                header_row = header_row.push(
                    button(lucide_icon(LucideIcon::RotateCcw, 11.0, TEXT_SECONDARY))
                        .on_press(Message::SetMouseSensitivity(1.0))
                        .padding([2, 5])
                        .style(ghost_button),
                );
            }

            let popover = container(
                column![
                    header_row,
                    slider(
                        0.2..=3.0,
                        self.mouse_sensitivity,
                        Message::SetMouseSensitivity
                    )
                    .step(0.05_f32)
                    .width(Length::Fill),
                    rule::horizontal(1),
                    toggler(self.key_click_map)
                        .label(tr.key_click_map_label())
                        .on_toggle(Message::SetKeyClickMap)
                        .size(18.0)
                        .text_size(12.0)
                        .text_wrapping(Wrapping::None)
                        .style(switch_toggler_style),
                ]
                .spacing(10),
            )
            .padding([12, 14])
            .width(Length::Fixed(SETTINGS_POPOVER_WIDTH))
            .height(Length::Fixed(SETTINGS_POPOVER_HEIGHT))
            .style(|_theme| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.08, 0.09, 0.13, 0.94))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
                    width: 1.0,
                    radius: 10.0.into(),
                },
                text_color: Some(TEXT_PRIMARY),
                ..Default::default()
            });

            let popover_row = row![space::horizontal(), popover].padding(Padding {
                top: SETTINGS_POPOVER_TOP_GAP,
                right: SETTINGS_POPOVER_RIGHT_MARGIN,
                bottom: 0.0,
                left: 0.0,
            });

            return column![titlebar, popover_row, space::vertical()]
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }

        column![titlebar, space::vertical()]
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
                    row![
                        lucide_icon(LucideIcon::RefreshCw, 12.0, TEXT_SECONDARY),
                        text(tr.refresh_windows_button())
                            .size(12)
                            .wrapping(Wrapping::None),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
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
            row![
                lucide_icon(LucideIcon::Gamepad2, 14.0, pad_color),
                text(tr.controller_status(self.local_controller_name.as_deref()))
                    .size(12)
                    .color(pad_color),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        };

        let sens_setting = row![
            lucide_icon(LucideIcon::MousePointer2, 12.0, TEXT_SECONDARY),
            text(tr.mouse_sensitivity_label())
                .size(12)
                .color(TEXT_SECONDARY)
                .wrapping(Wrapping::None),
            slider(
                0.2..=3.0,
                self.mouse_sensitivity,
                Message::SetMouseSensitivity
            )
            .step(0.05_f32)
            .width(Length::Fixed(96.0)),
            text(format!("{:.2}x", self.mouse_sensitivity))
                .size(12)
                .color(TEXT_PRIMARY)
                .wrapping(Wrapping::None),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let bottom_bar = row![
            status_item,
            space::horizontal(),
            sens_setting,
            button(
                row![
                    lucide_icon(LucideIcon::Globe, 12.0, TEXT_SECONDARY),
                    text(tr.switch_language_label())
                        .size(12)
                        .wrapping(Wrapping::None),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleLanguage)
            .padding([4, 10])
            .style(ghost_button),
        ]
        .spacing(14)
        .align_y(Alignment::Center);

        let root_col = column![
            row![join_card, share_card].spacing(18).height(Length::Fill),
            bottom_bar,
        ]
        .spacing(12);

        let title_label = container(
            text("Sharpray")
                .size(13)
                .color(TEXT_SECONDARY)
                .wrapping(Wrapping::None),
        )
        .width(Length::Fill)
        .height(Length::Fixed(TITLEBAR_HEIGHT))
        .align_x(Horizontal::Center)
        .align_y(iced_core::alignment::Vertical::Center);

        let body = container(root_col)
            .padding(Padding {
                top: 4.0,
                right: 22.0,
                bottom: 18.0,
                left: 22.0,
            })
            .width(Length::Fill)
            .height(Length::Fill);

        #[cfg(target_os = "macos")]
        let top_strip: UiElement<'_> = title_label.into();

        #[cfg(not(target_os = "macos"))]
        let top_strip: UiElement<'_> = row![
            space::horizontal().width(Length::Fixed(CAPTION_BUTTONS_WIDTH)),
            title_label,
            window_caption_controls(),
        ]
        .height(Length::Fixed(TITLEBAR_HEIGHT))
        .align_y(Alignment::Center)
        .into();

        column![top_strip, body]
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

fn stream_stats_row<'a>(fps: String, rtt: String, color: Color) -> UiElement<'a> {
    let sep = container(rule::vertical(1).style(|_theme| rule::Style {
        color: Color::from_rgba(1.0, 1.0, 1.0, 0.18),
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    }))
    .height(Length::Fixed(11.0));

    row![
        text(fps).size(12).color(color).wrapping(Wrapping::None),
        sep,
        text(rtt).size(12).color(color).wrapping(Wrapping::None),
    ]
    .spacing(7)
    .align_y(Alignment::Center)
    .into()
}

fn titlebar_tooltip<'a>(content: impl Into<UiElement<'a>>, label: &'a str) -> UiElement<'a> {
    tooltip(
        content,
        container(
            text(label)
                .size(11)
                .color(TEXT_PRIMARY)
                .wrapping(Wrapping::None),
        )
        .padding([4, 8])
        .style(|_theme| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.08, 0.09, 0.13, 0.96))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }),
        tooltip::Position::Bottom,
    )
    .gap(6.0)
    .padding(0.0)
    .into()
}

fn lucide_icon<'a>(icon: LucideIcon, size: f32, color: Color) -> UiElement<'a> {
    text(char::from(icon).to_string())
        .font(LUCIDE_FONT)
        .size(size)
        .color(color)
        .wrapping(Wrapping::None)
        .into()
}

fn titlebar_toggle_button(_theme: &Theme, status: button::Status, active: bool) -> button::Style {
    let bg = match (active, status) {
        (true, button::Status::Hovered) => Color::from_rgba(0.30, 0.56, 0.98, 0.32),
        (true, _) => Color::from_rgba(0.25, 0.52, 0.96, 0.22),
        (false, button::Status::Hovered) => Color::from_rgba(1.0, 1.0, 1.0, 0.12),
        (false, _) => Color::from_rgba(1.0, 1.0, 1.0, 0.06),
    };
    let border_color = if active {
        Color::from_rgba(0.35, 0.62, 1.0, 0.45)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.12)
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: if active { TEXT_PRIMARY } else { TEXT_MUTED },
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 6.0.into(),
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

#[cfg(not(target_os = "macos"))]
fn window_caption_controls<'a>() -> UiElement<'a> {
    let min_btn = button(
        container(
            text(char::from(LucideIcon::Minus).to_string())
                .font(LUCIDE_FONT)
                .size(13.0)
                .wrapping(Wrapping::None),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(iced_core::alignment::Vertical::Center),
    )
    .on_press(Message::WindowMinimize)
    .width(Length::Fixed(46.0))
    .height(Length::Fixed(TITLEBAR_HEIGHT))
    .padding(0)
    .style(|t, s| caption_button_style(t, s, false));

    let max_btn = button(
        container(
            text(char::from(LucideIcon::Square).to_string())
                .font(LUCIDE_FONT)
                .size(11.0)
                .wrapping(Wrapping::None),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(iced_core::alignment::Vertical::Center),
    )
    .on_press(Message::WindowToggleMaximize)
    .width(Length::Fixed(46.0))
    .height(Length::Fixed(TITLEBAR_HEIGHT))
    .padding(0)
    .style(|t, s| caption_button_style(t, s, false));

    let close_btn = button(
        container(
            text(char::from(LucideIcon::X).to_string())
                .font(LUCIDE_FONT)
                .size(14.0)
                .wrapping(Wrapping::None),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(iced_core::alignment::Vertical::Center),
    )
    .on_press(Message::WindowClose)
    .width(Length::Fixed(46.0))
    .height(Length::Fixed(TITLEBAR_HEIGHT))
    .padding(0)
    .style(|t, s| caption_button_style(t, s, true));

    row![min_btn, max_btn, close_btn].spacing(0).into()
}

#[cfg(not(target_os = "macos"))]
fn caption_button_style(_theme: &Theme, status: button::Status, is_close: bool) -> button::Style {
    let (bg, fg) = match status {
        button::Status::Hovered | button::Status::Pressed => {
            if is_close {
                (
                    Some(Background::Color(Color::from_rgb(0.769, 0.169, 0.110))),
                    Color::WHITE,
                )
            } else {
                (
                    Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.11))),
                    TEXT_PRIMARY,
                )
            }
        }
        _ => (None, TEXT_SECONDARY),
    };
    button::Style {
        background: bg,
        text_color: fg,
        border: Border::default(),
        ..Default::default()
    }
}
