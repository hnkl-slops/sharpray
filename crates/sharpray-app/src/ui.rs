//! Declarative `iced` UI views for Sharpray with live i18n localization (`Locale::Ja` / `Locale::En`).

use std::collections::BTreeMap;
use std::net::SocketAddr;

use iced_core::{Alignment, Background, Border, Color, Element, Length, Theme};
use iced_wgpu::Renderer;
use iced_widget::{button, column, container, row, scrollable, space, text, text_input};
use sharpray_capture::CapturePreset;
use sharpray_discovery::DiscoveredHost;
use sharpray_input::VirtualPadBackend;
use sharpray_net::{ClientTelemetry, ConnectedClientInfo};
use sharpray_protocol::{DEFAULT_QUIC_PORT, GamepadState, PeerOs, buttons};

use crate::i18n::{Locale, StatusBanner};

pub type UiElement<'a> = Element<'a, Message, Theme, Renderer>;

/// Bounding area (logical pixels from top-left) reserved for the overlay HUD so clicks on HUD buttons
/// are not forwarded as remote mouse clicks to the host game.
pub const HUD_SAFE_RECT_WIDTH: f32 = 820.0;
pub const HUD_SAFE_RECT_HEIGHT: f32 = 128.0;

#[derive(Debug, Clone)]
pub enum Message {
    ToggleLanguage,
    SelectCapturePreset(CapturePreset),
    ToggleHostAllowMouseKeyboard,
    StartHosting,
    StopHosting,
    ManualAddressChanged(String),
    ConnectManual,
    ConnectDiscovered(SocketAddr),
    DisconnectStream,
    ToggleOverlayHud,
    ToggleClientSendMouseKeyboard,
}

#[derive(Debug, Clone)]
pub struct ActiveStreamInfo {
    pub host_name: String,
    pub host_os: PeerOs,
    pub host_virtual_pad: bool,
    pub assigned_player_slot: Option<u8>,
    pub telemetry: ClientTelemetry,
    pub overlay_visible: bool,
    pub send_mouse_keyboard: bool,
}

pub struct AppUiState {
    pub locale: Locale,
    pub machine_name: String,
    pub local_lan_ip: String,
    pub present_mode_label: String,
    pub status_banner: StatusBanner,

    // Discovery & Client
    pub discovered_hosts: BTreeMap<String, DiscoveredHost>,
    pub manual_addr_input: String,
    pub active_stream: Option<ActiveStreamInfo>,

    // Local Physical Gamepad
    pub local_controller_name: Option<String>,
    pub local_gamepad_state: GamepadState,

    // Host State
    pub capture_preset: CapturePreset,
    pub host_allow_mouse_keyboard: bool,
    pub hosting_addr: Option<SocketAddr>,
    pub host_pipeline_summary: String,
    pub virtual_pad_backend: VirtualPadBackend,
    pub connected_clients: BTreeMap<u64, ConnectedClientInfo>,
    pub host_slot_inputs: BTreeMap<u8, GamepadState>,
}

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
            present_mode_label: "Auto".into(),
            status_banner: StatusBanner::Ready,
            discovered_hosts: BTreeMap::new(),
            manual_addr_input: format!("127.0.0.1:{DEFAULT_QUIC_PORT}"),
            active_stream: None,
            local_controller_name: None,
            local_gamepad_state: GamepadState::default(),
            capture_preset: CapturePreset::Hd720p60,
            host_allow_mouse_keyboard: true,
            hosting_addr: None,
            host_pipeline_summary: "H.264".into(),
            virtual_pad_backend,
            connected_clients: BTreeMap::new(),
            host_slot_inputs: BTreeMap::new(),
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
                button(text(tr.hud_show_button()).size(12))
                    .on_press(Message::ToggleOverlayHud)
                    .padding([4, 8]),
            )
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        }

        let slot_badge =
            tr.player_slot_badge(stream.assigned_player_slot, stream.host_virtual_pad);
        let pad_summary = format_gamepad_compact(&self.local_gamepad_state);

        let hud_card = container(
            column![
                row![
                    text(format!("Sharpray  •  {}", stream.host_name)).size(15),
                    text(format!("[{}]", stream.host_os.label()))
                        .size(13)
                        .color(Color::from_rgb(0.55, 0.78, 1.0)),
                    text(slot_badge)
                        .size(13)
                        .color(Color::from_rgb(0.45, 0.95, 0.65)),
                    space::horizontal(),
                    button(text(tr.hud_km_toggle_button(stream.send_mouse_keyboard)).size(12))
                        .on_press(Message::ToggleClientSendMouseKeyboard)
                        .padding([4, 8]),
                    button(text(tr.toggle_button_label()).size(12))
                        .on_press(Message::ToggleLanguage)
                        .padding([4, 8]),
                    button(text(tr.hud_hide_button()).size(12))
                        .on_press(Message::ToggleOverlayHud)
                        .padding([4, 8]),
                    button(text(tr.disconnect_button()).size(12))
                        .on_press(Message::DisconnectStream)
                        .padding([4, 10]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    text(tr.hud_telemetry_line(
                        stream.telemetry.video_fps,
                        stream.telemetry.rtt_ms,
                        stream.telemetry.host_encode_ms,
                        stream.telemetry.client_decode_ms,
                        stream.telemetry.dropped_frames,
                    ))
                    .size(12)
                    .color(Color::from_rgb(0.82, 0.86, 0.92)),
                ],
                text(tr.hud_pad_line(self.local_controller_name.as_deref(), &pad_summary))
                    .size(12)
                    .color(Color::from_rgb(0.68, 0.74, 0.84)),
            ]
            .spacing(6),
        )
        .padding(12)
        .max_width(800)
        .style(|_theme| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.05, 0.07, 0.11, 0.86))),
            border: Border {
                color: Color::from_rgba(0.35, 0.55, 0.95, 0.45),
                width: 1.0,
                radius: 10.0.into(),
            },
            text_color: Some(Color::WHITE),
            ..Default::default()
        });

        container(hud_card)
            .padding(16)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_lobby(&self) -> UiElement<'_> {
        let tr = self.locale;

        let header = container(
            row![
                column![
                    text("Sharpray").size(28),
                    text(tr.app_subtitle())
                        .size(13)
                        .color(Color::from_rgb(0.62, 0.68, 0.78)),
                ]
                .spacing(2),
                space::horizontal(),
                row![
                    column![
                        text(format!(
                            "{} ({})  •  LAN {}",
                            self.machine_name,
                            PeerOs::current().label(),
                            self.local_lan_ip
                        ))
                        .size(13),
                        text(tr.swapchain_label(&self.present_mode_label))
                            .size(12)
                            .color(Color::from_rgb(0.45, 0.88, 0.68)),
                    ]
                    .align_x(Alignment::End)
                    .spacing(2),
                    button(text(tr.toggle_button_label()).size(13))
                        .on_press(Message::ToggleLanguage)
                        .padding([6, 12]),
                ]
                .spacing(14)
                .align_y(Alignment::Center),
            ]
            .align_y(Alignment::Center),
        )
        .padding([16, 20])
        .style(card_style);

        // Left Pane: Join a LAN Host
        let mut host_list = column![].spacing(8);
        if self.discovered_hosts.is_empty() {
            host_list = host_list.push(
                text(tr.mdns_scanning_hint())
                    .size(13)
                    .color(Color::from_rgb(0.6, 0.65, 0.75)),
            );
        } else {
            for host in self.discovered_hosts.values() {
                let pad_badge = tr.virtual_pad_ready_badge(host.virtual_gamepad);
                let addr_opt = host.preferred_socket_addr();
                let addr_label = addr_opt
                    .map(|a| a.to_string())
                    .unwrap_or_else(|| "unresolved".into());

                let mut connect_btn =
                    button(text(tr.connect_button()).size(13)).padding([6, 14]);
                if let Some(addr) = addr_opt {
                    connect_btn = connect_btn.on_press(Message::ConnectDiscovered(addr));
                }

                host_list = host_list.push(
                    container(
                        row![
                            column![
                                text(format!("{}  [{}]", host.display_name, host.os.label()))
                                    .size(15),
                                text(format!(
                                    "{addr_label}  •  {pad_badge}  •  {}",
                                    tr.players_count(host.active_players, host.max_players)
                                ))
                                .size(12)
                                .color(Color::from_rgb(0.65, 0.72, 0.82)),
                            ]
                            .spacing(3),
                            space::horizontal(),
                            connect_btn,
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding(12)
                    .style(subcard_style),
                );
            }
        }

        let join_panel = container(
            column![
                text(tr.join_section_title()).size(19),
                text(tr.join_section_subtitle())
                    .size(12)
                    .color(Color::from_rgb(0.62, 0.68, 0.78)),
                scrollable(host_list).height(Length::Fill),
                row![
                    text_input(tr.manual_addr_placeholder(), &self.manual_addr_input)
                        .on_input(Message::ManualAddressChanged)
                        .on_submit(Message::ConnectManual)
                        .padding(8)
                        .size(14),
                    button(text(tr.direct_connect_button()).size(14))
                        .on_press(Message::ConnectManual)
                        .padding([8, 16]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(12),
        )
        .padding(18)
        .width(Length::FillPortion(1))
        .height(Length::Fill)
        .style(card_style);

        // Right Pane: Host This Machine
        let preset_controls = row![
            button(
                text(tr.preset_label(
                    CapturePreset::Hd720p60,
                    self.capture_preset == CapturePreset::Hd720p60
                ))
                .size(12)
            )
            .on_press(Message::SelectCapturePreset(CapturePreset::Hd720p60))
            .padding([5, 10]),
            button(
                text(tr.preset_label(
                    CapturePreset::Fhd1080p60,
                    self.capture_preset == CapturePreset::Fhd1080p60
                ))
                .size(12)
            )
            .on_press(Message::SelectCapturePreset(CapturePreset::Fhd1080p60))
            .padding([5, 10]),
            space::horizontal(),
            button(text(tr.allow_remote_km_button(self.host_allow_mouse_keyboard)).size(12))
                .on_press(Message::ToggleHostAllowMouseKeyboard)
                .padding([5, 10]),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let host_action = if let Some(bound) = self.hosting_addr {
            row![
                text(tr.hosting_active_on(bound, &self.host_pipeline_summary))
                    .size(14)
                    .color(Color::from_rgb(0.45, 0.95, 0.65)),
                space::horizontal(),
                button(text(tr.stop_hosting_button()).size(14))
                    .on_press(Message::StopHosting)
                    .padding([8, 16]),
            ]
            .align_y(Alignment::Center)
        } else {
            row![
                text(tr.not_hosting())
                    .size(14)
                    .color(Color::from_rgb(0.65, 0.7, 0.8)),
                space::horizontal(),
                button(text(tr.start_hosting_button()).size(14))
                    .on_press(Message::StartHosting)
                    .padding([8, 16]),
            ]
            .align_y(Alignment::Center)
        };

        let mut clients_col = column![].spacing(6);
        if self.connected_clients.is_empty() {
            clients_col = clients_col.push(
                text(tr.no_clients_connected())
                    .size(13)
                    .color(Color::from_rgb(0.58, 0.64, 0.74)),
            );
        } else {
            for client in self.connected_clients.values() {
                let slot_str = tr.player_slot_badge(client.player_slot, true);
                let pad_live = client
                    .player_slot
                    .and_then(|s| self.host_slot_inputs.get(&s))
                    .map(format_gamepad_compact)
                    .unwrap_or_else(|| tr.waiting_for_input().into());

                clients_col = clients_col.push(
                    container(
                        column![
                            text(format!(
                                "{} ({}) — {} @ {}",
                                client.name,
                                client.os.label(),
                                slot_str,
                                client.addr
                            ))
                            .size(13),
                            text(tr.input_prefix(&pad_live))
                                .size(12)
                                .color(Color::from_rgb(0.55, 0.82, 0.98)),
                        ]
                        .spacing(2),
                    )
                    .padding(10)
                    .width(Length::Fill)
                    .style(subcard_style),
                );
            }
        }

        let host_panel = container(
            column![
                text(tr.host_section_title()).size(19),
                text(tr.virtual_pad_backend_label(&self.virtual_pad_backend))
                    .size(12)
                    .color(Color::from_rgb(0.62, 0.68, 0.78)),
                preset_controls,
                container(host_action).padding(10).style(subcard_style),
                text(tr.connected_players_heading()).size(14),
                scrollable(clients_col).height(Length::Fill),
            ]
            .spacing(10),
        )
        .padding(18)
        .width(Length::FillPortion(1))
        .height(Length::Fill)
        .style(card_style);

        let pad_compact = format_gamepad_compact(&self.local_gamepad_state);
        let footer = container(
            column![
                row![
                    text(tr.local_gamepad_footer(
                        self.local_controller_name.as_deref(),
                        &pad_compact
                    ))
                    .size(13),
                    space::horizontal(),
                    text(tr.format_status(&self.status_banner))
                        .size(13)
                        .color(Color::from_rgb(0.58, 0.82, 1.0)),
                ]
                .align_y(Alignment::Center),
                text("OpenH264 Video Codec provided by Cisco Systems, Inc.")
                    .size(10)
                    .color(Color::from_rgb(0.42, 0.46, 0.54)),
            ]
            .spacing(3),
        )
        .padding([10, 18])
        .style(card_style);

        container(
            column![
                header,
                row![join_panel, host_panel]
                    .spacing(16)
                    .height(Length::Fill),
                footer,
            ]
            .spacing(12),
        )
        .padding(16)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

fn format_gamepad_compact(s: &GamepadState) -> String {
    let mut pressed = Vec::new();
    for (mask, name) in [
        (buttons::SOUTH, "A"),
        (buttons::EAST, "B"),
        (buttons::WEST, "X"),
        (buttons::NORTH, "Y"),
        (buttons::LEFT_BUMPER, "LB"),
        (buttons::RIGHT_BUMPER, "RB"),
        (buttons::START, "START"),
        (buttons::SELECT, "SELECT"),
        (buttons::DPAD_UP, "UP"),
        (buttons::DPAD_DOWN, "DOWN"),
        (buttons::DPAD_LEFT, "LEFT"),
        (buttons::DPAD_RIGHT, "RIGHT"),
    ] {
        if s.is_pressed(mask) {
            pressed.push(name);
        }
    }
    let btns = if pressed.is_empty() {
        "-".to_string()
    } else {
        pressed.join("+")
    };
    format!(
        "Btn[{btns}]  LS({:+6},{:+6})  RS({:+6},{:+6})  LT:{:3} RT:{:3}",
        s.left_stick_x,
        s.left_stick_y,
        s.right_stick_x,
        s.right_stick_y,
        s.left_trigger,
        s.right_trigger
    )
}

fn card_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgb(0.08, 0.10, 0.15))),
        border: Border {
            color: Color::from_rgb(0.18, 0.23, 0.33),
            width: 1.0,
            radius: 12.0.into(),
        },
        text_color: Some(Color::from_rgb(0.93, 0.95, 0.98)),
        ..Default::default()
    }
}

fn subcard_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgb(0.11, 0.14, 0.21))),
        border: Border {
            color: Color::from_rgb(0.22, 0.28, 0.40),
            width: 1.0,
            radius: 8.0.into(),
        },
        text_color: Some(Color::from_rgb(0.93, 0.95, 0.98)),
        ..Default::default()
    }
}
