#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Sharpray native desktop entry point.

mod i18n;
mod ui;
mod video_pass;
mod winit_iced;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use iced_core::keyboard::Modifiers;
use iced_core::mouse;
use iced_core::{Color, Font, Point, Size, Theme, clipboard, renderer};
use iced_graphics::text::cosmic_text;
use iced_graphics::{Shell, Viewport};
use iced_runtime::user_interface::{self, UserInterface};
use sharpray_audio::{AudioPlayer, HostSystemAudioCapturer};
use sharpray_capture::{
    AudioChunkSender, CapturePreset, CaptureTarget, SharedTargetRect, Yuv420pFrame,
    list_shareable_windows, new_shared_target_rect, open_capturer_for_target,
};
use sharpray_codec::{H264StreamEncoder, load_or_download_openh264};
use sharpray_discovery::{DiscoveryEvent, LanDiscovery, detect_primary_lan_ip, local_machine_name};
use sharpray_input::{DesktopInputInjector, PhysicalGamepadReader, VirtualGamepadManager};
use sharpray_net::{ClientEvent, ClientSession, ClientTelemetry, HostEvent, HostServer};
use sharpray_protocol::{
    AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, AudioPacket, DEFAULT_QUIC_PORT, DesktopControlInput,
    HostCapabilities, PointerDatagram, RemoteMouseButton, StreamConfig, VideoCodec,
};
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};
use ui::{
    ActiveStreamInfo, AppUiState, Message, SETTINGS_POPOVER_HEIGHT, SETTINGS_POPOVER_WIDTH,
    ShareSourceMode, TITLEBAR_HEIGHT,
};
#[cfg(not(target_os = "macos"))]
use ui::{CAPTION_BUTTONS_WIDTH, STREAM_HUD_RIGHT_CONTROLS_WIDTH};
use video_pass::YuvVideoPass;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
#[cfg(not(target_os = "macos"))]
use winit::event::MouseButton;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WinitKey, KeyCode, NamedKey, PhysicalKey};
use winit::window::{CursorGrabMode, Icon as WinitIcon, Window, WindowAttributes, WindowId};
#[cfg(not(target_os = "macos"))]
use winit::window::{CursorIcon, ResizeDirection};

use i18n::{Locale, UiNotice};

const LOBBY_DEFAULT_SIZE: LogicalSize<f64> = LogicalSize::new(960.0, 620.0);
const LOBBY_MIN_SIZE: LogicalSize<f64> = LogicalSize::new(780.0, 500.0);
const LOBBY_MAX_SIZE: LogicalSize<f64> = LogicalSize::new(1120.0, 720.0);
const APP_ICON_256_PNG: &[u8] = include_bytes!("../../../assets/icon_256.png");
#[cfg(target_os = "macos")]
const APP_ICON_MACOS_ICNS: &[u8] = include_bytes!("../../../macos/AppIcon.icns");

fn load_app_window_icon() -> Option<WinitIcon> {
    let img = image::load_from_memory(APP_ICON_256_PNG).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    WinitIcon::from_rgba(img.into_raw(), w, h).ok()
}

#[cfg(target_os = "macos")]
fn set_macos_dock_icon() {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    use std::ffi::c_void;

    unsafe {
        let Some(ns_data_cls) = AnyClass::get(c"NSData") else {
            return;
        };
        let Some(ns_image_cls) = AnyClass::get(c"NSImage") else {
            return;
        };
        let Some(ns_app_cls) = AnyClass::get(c"NSApplication") else {
            return;
        };

        let data: *mut AnyObject = msg_send![
            ns_data_cls,
            dataWithBytes: APP_ICON_MACOS_ICNS.as_ptr().cast::<c_void>(),
            length: APP_ICON_MACOS_ICNS.len()
        ];
        if data.is_null() {
            return;
        }
        let alloc_img: *mut AnyObject = msg_send![ns_image_cls, alloc];
        if alloc_img.is_null() {
            return;
        }
        let img: *mut AnyObject = msg_send![alloc_img, initWithData: data];
        if img.is_null() {
            return;
        }
        let app: *mut AnyObject = msg_send![ns_app_cls, sharedApplication];
        if !app.is_null() {
            let _: () = msg_send![app, setApplicationIconImage: img];
        }
        let _: () = msg_send![img, release];
    }
}

#[cfg(target_os = "macos")]
mod macos_cursor {
    #[cfg(target_arch = "aarch64")]
    type BooleanT = u32;
    #[cfg(not(target_arch = "aarch64"))]
    type BooleanT = i32;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayHideCursor(display: u32) -> i32;
        fn CGDisplayShowCursor(display: u32) -> i32;
        fn CGAssociateMouseAndMouseCursorPosition(connected: BooleanT) -> i32;
    }

    /// macOS 14+ WindowServer ignores `CGAssociateMouseAndMouseCursorPosition(false)` unless
    /// the cursor is genuinely hidden via `CGDisplayHideCursor` (`winit`'s `set_cursor_visible(false)`
    /// only sets a transparent `NSCursor` image, leaving `CGCursorIsVisible() == true`).
    pub fn hide_and_lock(hidden_flag: &mut bool) {
        unsafe {
            if !*hidden_flag {
                let _ = CGDisplayHideCursor(CGMainDisplayID());
                *hidden_flag = true;
            }
            let _ = CGAssociateMouseAndMouseCursorPosition(0);
        }
    }

    pub fn unlock_and_show(hidden_flag: &mut bool) {
        unsafe {
            let _ = CGAssociateMouseAndMouseCursorPosition(1);
            if *hidden_flag {
                let _ = CGDisplayShowCursor(CGMainDisplayID());
                *hidden_flag = false;
            }
        }
    }
}

type PendingConnectResult = anyhow::Result<(
    ClientSession,
    mpsc::UnboundedReceiver<ClientEvent>,
    watch::Receiver<Option<Arc<Yuv420pFrame>>>,
    AudioPlayer,
)>;

/// Configures `cosmic-text` to use Japanese Han unification (`"ja"` instead of `"ja-JP"`,
/// avoiding Chinese `PingFang SC` / `Microsoft YaHei` fallback) and selects an authentic
/// OS-native Japanese sans-serif UI font when available.
fn configure_native_ui_font() -> Font {
    const CANDIDATES: &[&str] = &[
        // macOS
        "Hiragino Sans",
        "Hiragino Kaku Gothic ProN",
        // Windows
        "Yu Gothic UI",
        "BIZ UDPGothic",
        "Meiryo UI",
        "Yu Gothic",
        // Linux
        "Noto Sans CJK JP",
        "IPAPGothic",
    ];

    let Ok(mut fs_guard) = iced_graphics::text::font_system().write() else {
        return Font::DEFAULT;
    };

    let mut selected: Option<&'static str> = None;
    for &candidate in CANDIDATES {
        let exists = fs_guard.raw().db().faces().any(|face| {
            face.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(candidate))
        });
        if exists {
            selected = Some(candidate);
            break;
        }
    }

    let placeholder = cosmic_text::FontSystem::new_with_locale_and_db(
        "ja".to_string(),
        cosmic_text::fontdb::Database::new(),
    );
    let old_fs = std::mem::replace(fs_guard.raw(), placeholder);
    let (_old_locale, mut db) = old_fs.into_locale_and_db();
    db.load_font_data(lucide_icons::LUCIDE_FONT_BYTES.to_vec());
    if let Some(family) = selected {
        db.set_sans_serif_family(family);
    }
    *fs_guard.raw() = cosmic_text::FontSystem::new_with_locale_and_db("ja".to_string(), db);

    match selected {
        Some(family) => Font::with_name(family),
        None => Font::DEFAULT,
    }
}

#[cfg(not(target_os = "macos"))]
fn resize_direction_at(pos: Point, win_size: Size) -> Option<ResizeDirection> {
    const BORDER: f32 = 6.0;
    let left = pos.x <= BORDER;
    let right = pos.x >= win_size.width - BORDER;
    let top = pos.y <= BORDER;
    let bottom = pos.y >= win_size.height - BORDER;

    match (left, right, top, bottom) {
        (true, _, true, _) => Some(ResizeDirection::NorthWest),
        (_, true, true, _) => Some(ResizeDirection::NorthEast),
        (true, _, _, true) => Some(ResizeDirection::SouthWest),
        (_, true, _, true) => Some(ResizeDirection::SouthEast),
        (true, _, _, _) => Some(ResizeDirection::West),
        (_, true, _, _) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (_, _, _, true) => Some(ResizeDirection::South),
        _ => None,
    }
}

#[cfg(not(target_os = "macos"))]
fn resize_cursor_icon(dir: ResizeDirection) -> CursorIcon {
    match dir {
        ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::NwseResize,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::NeswResize,
        ResizeDirection::West | ResizeDirection::East => CursorIcon::EwResize,
        ResizeDirection::North | ResizeDirection::South => CursorIcon::NsResize,
    }
}

fn apply_window_mode(gpu: Option<&GpuContext>, is_streaming: bool) {
    let Some(gpu) = gpu else {
        return;
    };
    if is_streaming {
        gpu.window.set_max_inner_size(None::<LogicalSize<f64>>);
    } else {
        if gpu.window.is_maximized() {
            gpu.window.set_maximized(false);
        }
        gpu.window.set_max_inner_size(Some(LOBBY_MAX_SIZE));
        let cur = gpu
            .window
            .inner_size()
            .to_logical::<f64>(gpu.window.scale_factor());
        if cur.width > LOBBY_MAX_SIZE.width || cur.height > LOBBY_MAX_SIZE.height {
            let clamped = LogicalSize::new(
                cur.width.min(LOBBY_MAX_SIZE.width),
                cur.height.min(LOBBY_MAX_SIZE.height),
            );
            let _ = gpu.window.request_inner_size(clamped);
        }
    }
}

fn select_low_latency_present_mode(caps: &wgpu::SurfaceCapabilities) -> wgpu::PresentMode {
    for preferred in [
        wgpu::PresentMode::Mailbox,
        wgpu::PresentMode::Immediate,
        wgpu::PresentMode::AutoNoVsync,
        wgpu::PresentMode::Fifo,
    ] {
        if caps.present_modes.contains(&preferred) {
            return preferred;
        }
    }
    caps.present_modes
        .first()
        .copied()
        .unwrap_or(wgpu::PresentMode::Fifo)
}

struct GpuContext {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_config: wgpu::SurfaceConfiguration,
    viewport: Viewport,
    video_pass: YuvVideoPass,
    iced_renderer: iced_wgpu::Renderer,
    ui_cache: Option<user_interface::Cache>,
}

impl GpuContext {
    async fn new(window: Arc<Window>, default_font: Font) -> anyhow::Result<Self> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..Default::default()
        });
        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("sharpray_device"),
                memory_hints: wgpu::MemoryHints::Performance,
                ..Default::default()
            })
            .await?;

        let phys = window.inner_size();
        let scale = window.scale_factor() as f32;
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| caps.formats.first().copied())
            .unwrap_or(wgpu::TextureFormat::Bgra8UnormSrgb);
        let present_mode = select_low_latency_present_mode(&caps);

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: phys.width.max(1),
            height: phys.height.max(1),
            present_mode,
            alpha_mode: caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: vec![],
            desired_maximum_frame_latency: 1,
        };
        surface.configure(&device, &surface_config);

        let viewport = Viewport::with_physical_size(
            Size::new(surface_config.width, surface_config.height),
            scale,
        );
        let video_pass = YuvVideoPass::new(&device, format);
        let engine = iced_wgpu::Engine::new(
            &adapter,
            device.clone(),
            queue.clone(),
            format,
            None,
            Shell::headless(),
        );
        let iced_renderer = iced_wgpu::Renderer::new(engine, default_font, iced_core::Pixels(14.0));

        info!(
            "Initialized wgpu ({:?}, format={:?}, present_mode={:?})",
            adapter.get_info().backend,
            format,
            present_mode
        );

        Ok(Self {
            window,
            surface,
            device,
            queue,
            surface_config,
            viewport,
            video_pass,
            iced_renderer,
            ui_cache: Some(user_interface::Cache::new()),
        })
    }

    fn resize(&mut self, width: u32, height: u32, scale_factor: f64) {
        if width == 0 || height == 0 {
            return;
        }
        self.surface_config.width = width;
        self.surface_config.height = height;
        self.surface.configure(&self.device, &self.surface_config);
        self.viewport = Viewport::with_physical_size(Size::new(width, height), scale_factor as f32);
    }
}

struct ActiveHostRuntime {
    server: HostServer,
    events_rx: mpsc::UnboundedReceiver<HostEvent>,
    stop_flag: Arc<AtomicBool>,
    force_idr_flag: Arc<AtomicBool>,
    audio_enabled_flag: Arc<AtomicBool>,
    target_watch_tx: watch::Sender<(CapturePreset, CaptureTarget)>,
    target_rect: SharedTargetRect,
    _system_audio_capturer: HostSystemAudioCapturer,
}

struct ActiveClientRuntime {
    session: ClientSession,
    events_rx: mpsc::UnboundedReceiver<ClientEvent>,
    frame_rx: watch::Receiver<Option<Arc<Yuv420pFrame>>>,
    audio_player: AudioPlayer,
}

struct SharprayApp {
    rt: tokio::runtime::Runtime,
    default_font: Font,
    gpu: Option<GpuContext>,
    theme: Theme,
    ui_state: AppUiState,

    // Input & iced state
    #[cfg(not(target_os = "macos"))]
    exit_requested: bool,
    window_focused: bool,
    pointer_locked: bool,
    #[cfg(target_os = "macos")]
    macos_cg_cursor_hidden: bool,
    warp_settled_at: Option<Instant>,
    rel_mouse_rem_x: f64,
    rel_mouse_rem_y: f64,
    cursor_position: Option<Point>,
    modifiers: Modifiers,
    pending_iced_events: Vec<iced_core::Event>,
    gamepad_reader: PhysicalGamepadReader,
    virtual_pad_mgr: VirtualGamepadManager,
    desktop_injector: DesktopInputInjector,

    // Networking & discovery
    discovery: LanDiscovery,
    discovery_rx: mpsc::UnboundedReceiver<DiscoveryEvent>,
    host_runtime: Option<ActiveHostRuntime>,
    client_runtime: Option<ActiveClientRuntime>,
    pending_connect_rx: Option<mpsc::UnboundedReceiver<PendingConnectResult>>,
}

impl SharprayApp {
    fn new(rt: tokio::runtime::Runtime, default_font: Font) -> Self {
        let machine_name = local_machine_name();
        let local_ip = detect_primary_lan_ip()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .to_string();
        let virtual_pad_mgr = VirtualGamepadManager::new();
        let gamepad_reader = PhysicalGamepadReader::new();
        let desktop_injector = DesktopInputInjector::new();
        let (discovery, discovery_rx) = LanDiscovery::start();

        let locale = Locale::detect();
        let mut ui_state = AppUiState::new(
            locale,
            machine_name,
            local_ip,
            virtual_pad_mgr.backend().clone(),
        );
        ui_state.local_controller_name = gamepad_reader.active_controller_name();

        Self {
            rt,
            default_font,
            gpu: None,
            theme: Theme::TokyoNight,
            ui_state,
            #[cfg(not(target_os = "macos"))]
            exit_requested: false,
            window_focused: true,
            pointer_locked: false,
            #[cfg(target_os = "macos")]
            macos_cg_cursor_hidden: false,
            warp_settled_at: None,
            rel_mouse_rem_x: 0.0,
            rel_mouse_rem_y: 0.0,
            cursor_position: None,
            modifiers: Modifiers::empty(),
            pending_iced_events: Vec::new(),
            gamepad_reader,
            virtual_pad_mgr,
            desktop_injector,
            discovery,
            discovery_rx,
            host_runtime: None,
            client_runtime: None,
            pending_connect_rx: None,
        }
    }

    fn refresh_window_list(&mut self) {
        self.ui_state.available_windows = list_shareable_windows();
        if let CaptureTarget::Window { id, .. } = &self.ui_state.capture_target {
            let still_open = self.ui_state.available_windows.iter().any(|w| w.id == *id);
            if !still_open && let Some(first) = self.ui_state.available_windows.first() {
                self.ui_state.capture_target = CaptureTarget::Window {
                    id: first.id,
                    label: first.display_label(),
                };
                self.notify_live_capture_target_changed();
            }
        }
    }

    fn notify_live_capture_target_changed(&self) {
        if let Some(host) = &self.host_runtime {
            let _ = host.target_watch_tx.send((
                self.ui_state.capture_preset,
                self.ui_state.capture_target.clone(),
            ));
        }
    }

    fn handle_message(&mut self, msg: Message) {
        match msg {
            Message::ToggleLanguage => {
                self.ui_state.locale = self.ui_state.locale.toggle();
            }
            Message::SelectShareSourceMode(mode) => {
                self.ui_state.share_source_mode = mode;
                match mode {
                    ShareSourceMode::FullScreen => {
                        if self.ui_state.capture_target != CaptureTarget::PrimaryDisplay {
                            self.ui_state.capture_target = CaptureTarget::PrimaryDisplay;
                            self.notify_live_capture_target_changed();
                        }
                    }
                    ShareSourceMode::Window => {
                        self.ui_state.available_windows = list_shareable_windows();
                        if matches!(self.ui_state.capture_target, CaptureTarget::PrimaryDisplay)
                            && let Some(first) = self.ui_state.available_windows.first()
                        {
                            self.ui_state.capture_target = CaptureTarget::Window {
                                id: first.id,
                                label: first.display_label(),
                            };
                            self.notify_live_capture_target_changed();
                        }
                    }
                }
            }
            Message::RefreshWindows => {
                self.refresh_window_list();
            }
            Message::SelectWindowTarget(id, label) => {
                let next = CaptureTarget::Window { id, label };
                if self.ui_state.capture_target != next {
                    self.ui_state.share_source_mode = ShareSourceMode::Window;
                    self.ui_state.capture_target = next;
                    self.notify_live_capture_target_changed();
                }
            }
            Message::SelectCapturePreset(preset) => {
                if self.ui_state.capture_preset != preset {
                    self.ui_state.capture_preset = preset;
                    self.notify_live_capture_target_changed();
                }
            }
            Message::SetHostShareAudio(enabled) => {
                self.ui_state.host_share_audio = enabled;
                if let Some(host) = &self.host_runtime {
                    host.audio_enabled_flag.store(enabled, Ordering::Relaxed);
                }
            }
            Message::SetHostAllowMouseKeyboard(allowed) => {
                self.ui_state.host_allow_mouse_keyboard = allowed;
                self.desktop_injector.set_enabled(allowed);
            }
            Message::StartHosting => self.start_hosting(),
            Message::StopHosting => self.stop_hosting(),
            Message::ManualAddressChanged(val) => {
                self.ui_state.manual_addr_input = val;
                if matches!(self.ui_state.notice, UiNotice::InvalidAddress) {
                    self.ui_state.notice = UiNotice::None;
                }
            }
            Message::ConnectManual => {
                match self.ui_state.manual_addr_input.trim().parse::<SocketAddr>() {
                    Ok(addr) => self.begin_connect(addr),
                    Err(_) => {
                        self.ui_state.notice = UiNotice::InvalidAddress;
                    }
                }
            }
            Message::ConnectDiscovered(addr) => self.begin_connect(addr),
            Message::DisconnectStream => self.disconnect_client(UiNotice::None),
            Message::ToggleOverlayHud => {
                if let Some(stream) = &mut self.ui_state.active_stream {
                    stream.overlay_visible = !stream.overlay_visible;
                    if !stream.overlay_visible {
                        self.ui_state.settings_popover_open = false;
                    }
                }
                self.sync_pointer_lock();
            }
            Message::ToggleSettingsPopover => {
                self.ui_state.settings_popover_open = !self.ui_state.settings_popover_open;
            }
            Message::SetClientPlayAudio(play) => {
                if let Some(stream) = &mut self.ui_state.active_stream {
                    stream.play_audio = play;
                }
                if let Some(client) = &self.client_runtime {
                    client.audio_player.set_muted(!play);
                }
            }
            Message::SetClientSendMouseKeyboard(enabled) => {
                if let Some(stream) = &mut self.ui_state.active_stream {
                    stream.send_mouse_keyboard = enabled;
                }
                self.sync_pointer_lock();
            }
            Message::SetMouseSensitivity(val) => {
                self.ui_state.mouse_sensitivity = val.clamp(0.2, 3.0);
            }
            Message::SetKeyClickMap(enabled) => {
                self.ui_state.key_click_map = enabled;
                if !enabled && let Some(client) = &self.client_runtime {
                    client
                        .session
                        .send_desktop_control(DesktopControlInput::MouseButton {
                            button: RemoteMouseButton::Left,
                            pressed: false,
                        });
                    client
                        .session
                        .send_desktop_control(DesktopControlInput::MouseButton {
                            button: RemoteMouseButton::Right,
                            pressed: false,
                        });
                }
            }
            #[cfg(not(target_os = "macos"))]
            Message::WindowMinimize => {
                if let Some(gpu) = &self.gpu {
                    gpu.window.set_minimized(true);
                }
            }
            #[cfg(not(target_os = "macos"))]
            Message::WindowToggleMaximize => {
                if let Some(gpu) = &self.gpu {
                    gpu.window.set_maximized(!gpu.window.is_maximized());
                }
            }
            #[cfg(not(target_os = "macos"))]
            Message::WindowClose => {
                self.disconnect_client(UiNotice::None);
                self.stop_hosting();
                self.exit_requested = true;
            }
        }
    }

    fn start_hosting(&mut self) {
        if self.host_runtime.is_some() {
            return;
        }
        self.ui_state.notice = UiNotice::None;

        if self.ui_state.share_source_mode == ShareSourceMode::Window
            && matches!(self.ui_state.capture_target, CaptureTarget::PrimaryDisplay)
        {
            self.refresh_window_list();
            if let Some(first) = self.ui_state.available_windows.first() {
                self.ui_state.capture_target = CaptureTarget::Window {
                    id: first.id,
                    label: first.display_label(),
                };
            }
        }

        let preset = self.ui_state.capture_preset;
        let initial_target = self.ui_state.capture_target.clone();
        let (width, height) = preset.dimensions();
        let target_fps = preset.fps();
        let bitrate_kbps = preset.bitrate_kbps();

        let h264_ready = load_or_download_openh264().is_ok();
        let cfg = if h264_ready {
            StreamConfig {
                width,
                height,
                target_fps,
                bitrate_kbps,
                codec: VideoCodec::H264,
            }
        } else {
            warn!("OpenH264 library unavailable; falling back to raw test transport");
            StreamConfig {
                width: 320,
                height: 180,
                target_fps: 60,
                bitrate_kbps: 20_000,
                codec: VideoCodec::RawYuv420pTest,
            }
        };

        let host_name = self.ui_state.machine_name.clone();
        let mut caps = HostCapabilities::for_current_os();
        caps.audio_share = self.ui_state.host_share_audio;
        caps.mouse_keyboard = self.ui_state.host_allow_mouse_keyboard;

        let primary_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_QUIC_PORT);
        let fallback_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);

        let bind_res = self.rt.block_on(async {
            match HostServer::bind(primary_addr, host_name.clone(), caps, cfg).await {
                Ok(ok) => Ok(ok),
                Err(_) => HostServer::bind(fallback_addr, host_name.clone(), caps, cfg).await,
            }
        });

        match bind_res {
            Ok((server, events_rx)) => {
                let bound = server.local_addr();
                if let Err(err) = self
                    .discovery
                    .publish_host(&host_name, bound.port(), caps, 0)
                {
                    warn!("mDNS publish failed: {err:#}");
                }

                let stop_flag = Arc::new(AtomicBool::new(false));
                let force_idr_flag = Arc::new(AtomicBool::new(true));
                let audio_enabled_flag = Arc::new(AtomicBool::new(self.ui_state.host_share_audio));
                let target_rect = new_shared_target_rect();
                let (target_watch_tx, target_watch_rx) =
                    watch::channel((preset, initial_target.clone()));

                let (audio_tx, audio_rx) = sync_channel::<Vec<i16>>(48);
                let system_audio_capturer =
                    HostSystemAudioCapturer::start(audio_tx.clone(), audio_enabled_flag.clone());

                // Spawn low-latency QUIC audio datagram sender thread.
                let audio_stop = stop_flag.clone();
                let audio_enabled_for_tx = audio_enabled_flag.clone();
                let audio_srv = server.clone();
                let audio_rt = self.rt.handle().clone();
                std::thread::Builder::new()
                    .name("sharpray-audio-tx".into())
                    .spawn(move || {
                        let mut seq: u32 = 0;
                        while !audio_stop.load(Ordering::Relaxed) {
                            match audio_rx.recv_timeout(Duration::from_millis(50)) {
                                Ok(samples) => {
                                    if !audio_enabled_for_tx.load(Ordering::Relaxed)
                                        || !audio_srv.has_connected_peers_blocking()
                                    {
                                        continue;
                                    }
                                    seq = seq.wrapping_add(1);
                                    let pkt = AudioPacket {
                                        seq,
                                        sample_rate: AUDIO_SAMPLE_RATE,
                                        channels: AUDIO_CHANNELS,
                                        samples,
                                    };
                                    let srv = audio_srv.clone();
                                    audio_rt.spawn(async move {
                                        srv.broadcast_audio_packet(pkt).await;
                                    });
                                }
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                    })
                    .ok();

                let thread_stop = stop_flag.clone();
                let thread_idr = force_idr_flag.clone();
                let thread_audio_en = audio_enabled_flag.clone();
                let thread_rect = target_rect.clone();
                let bcast_server = server.clone();
                let rt_handle = self.rt.handle().clone();

                std::thread::Builder::new()
                    .name("sharpray-capture-encode".into())
                    .spawn(move || {
                        run_host_capture_encode_loop(
                            preset,
                            initial_target,
                            target_watch_rx,
                            Some(audio_tx),
                            thread_audio_en,
                            thread_rect,
                            cfg,
                            bcast_server,
                            rt_handle,
                            thread_stop,
                            thread_idr,
                        );
                    })
                    .ok();

                self.ui_state.hosting_addr = Some(bound);
                self.ui_state.manual_addr_input = format!("127.0.0.1:{}", bound.port());
                self.host_runtime = Some(ActiveHostRuntime {
                    server,
                    events_rx,
                    stop_flag,
                    force_idr_flag,
                    audio_enabled_flag,
                    target_watch_tx,
                    target_rect,
                    _system_audio_capturer: system_audio_capturer,
                });
            }
            Err(err) => {
                error!("Failed to start Sharpray host: {err:#}");
                self.ui_state.notice = UiNotice::Error(err.to_string());
            }
        }
    }

    fn stop_hosting(&mut self) {
        if let Some(host) = self.host_runtime.take() {
            host.stop_flag.store(true, Ordering::Relaxed);
            host.server.shutdown();
        }
        self.discovery.unpublish_host();
        self.ui_state.hosting_addr = None;
        self.ui_state.connected_clients.clear();
    }

    fn begin_connect(&mut self, addr: SocketAddr) {
        self.disconnect_client(UiNotice::Connecting(addr));
        let client_name = self.ui_state.machine_name.clone();
        let (tx, rx) = mpsc::unbounded_channel();
        self.pending_connect_rx = Some(rx);

        self.rt.spawn(async move {
            let audio_player = AudioPlayer::new();
            let sink_player = audio_player.clone();
            let res = ClientSession::connect(
                addr,
                client_name,
                true,
                Some(Arc::new(move |pkt| {
                    sink_player.push_packet(&pkt);
                })),
            )
            .await
            .map(|(s, ev, fr)| (s, ev, fr, audio_player));
            let _ = tx.send(res);
        });
    }

    fn disconnect_client(&mut self, notice: UiNotice) {
        let was_streaming = self.ui_state.active_stream.is_some();
        if let Some(client) = self.client_runtime.take() {
            client.audio_player.set_muted(true);
            client.session.disconnect();
        }
        self.pending_connect_rx = None;
        self.ui_state.active_stream = None;
        self.ui_state.settings_popover_open = false;
        self.ui_state.notice = notice;
        if was_streaming {
            apply_window_mode(self.gpu.as_ref(), false);
        }
        self.sync_pointer_lock();
    }

    fn should_lock_pointer(&self) -> bool {
        let focused = self.gpu.as_ref().map_or(self.window_focused, |g| {
            self.window_focused && g.window.has_focus()
        });
        focused
            && self
                .ui_state
                .active_stream
                .as_ref()
                .is_some_and(|s| s.send_mouse_keyboard && !s.overlay_visible)
    }

    /// Locks & hides the OS cursor whenever the streaming client window is focused,
    /// Mouse/Keyboard forwarding is enabled, and the `F10` overlay menu is closed.
    fn sync_pointer_lock(&mut self) {
        self.apply_pointer_lock(false);
    }

    fn apply_pointer_lock(&mut self, force_regrab: bool) {
        let should_lock = self.should_lock_pointer();
        if !force_regrab && should_lock == self.pointer_locked {
            return;
        }

        let Some(gpu) = &self.gpu else {
            #[cfg(target_os = "macos")]
            macos_cursor::unlock_and_show(&mut self.macos_cg_cursor_hidden);
            self.pointer_locked = false;
            return;
        };

        if should_lock {
            let was_locked = self.pointer_locked;
            // Only warp to window center on initial lock transition (not on in-game clicks,
            // since `CGWarpMouseCursorPosition` suppresses mouse deltas for 250ms on macOS).
            if !was_locked {
                let phys = gpu.window.inner_size();
                if phys.width >= 4 && phys.height >= 4 {
                    let center =
                        PhysicalPosition::new((phys.width / 2) as i32, (phys.height / 2) as i32);
                    let _ = gpu.window.set_cursor_position(center);
                }
            }

            gpu.window.set_cursor_visible(false);
            let grabbed = gpu
                .window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| gpu.window.set_cursor_grab(CursorGrabMode::Confined));

            #[cfg(target_os = "macos")]
            macos_cursor::hide_and_lock(&mut self.macos_cg_cursor_hidden);

            if grabbed.is_ok() || cfg!(target_os = "macos") {
                self.pointer_locked = true;
                self.ui_state.pointer_locked = true;
                self.ui_state.settings_popover_open = false;
                if !was_locked {
                    self.warp_settled_at = Some(Instant::now() + Duration::from_millis(35));
                    self.rel_mouse_rem_x = 0.0;
                    self.rel_mouse_rem_y = 0.0;
                    gpu.window.request_redraw();
                }
            }
        } else {
            let was_locked = self.pointer_locked;
            #[cfg(target_os = "macos")]
            macos_cursor::unlock_and_show(&mut self.macos_cg_cursor_hidden);
            let _ = gpu.window.set_cursor_grab(CursorGrabMode::None);
            gpu.window.set_cursor_visible(true);
            self.pointer_locked = false;
            self.ui_state.pointer_locked = false;
            self.warp_settled_at = None;
            self.rel_mouse_rem_x = 0.0;
            self.rel_mouse_rem_y = 0.0;
            if was_locked {
                gpu.window.request_redraw();
            }
        }
    }

    fn is_cursor_over_hud(&self, pos: Point) -> bool {
        if self.ui_state.active_stream.is_none() || self.pointer_locked {
            return false;
        }
        if pos.y <= TITLEBAR_HEIGHT {
            return true;
        }
        if self.ui_state.settings_popover_open
            && let Some(gpu) = &self.gpu
        {
            let win_w = gpu.viewport.logical_size().width;
            let left = win_w - SETTINGS_POPOVER_WIDTH - 16.0;
            let bottom = TITLEBAR_HEIGHT + SETTINGS_POPOVER_HEIGHT + 12.0;
            if pos.x >= left && pos.y <= bottom {
                return true;
            }
        }
        false
    }

    fn try_forward_desktop_event(&self, event: &WindowEvent) {
        let (Some(stream), Some(client), Some(gpu)) = (
            &self.ui_state.active_stream,
            &self.client_runtime,
            &self.gpu,
        ) else {
            return;
        };
        if !stream.send_mouse_keyboard
            || stream.overlay_visible
            || self.ui_state.settings_popover_open
        {
            return;
        }

        let logical_win = gpu.viewport.logical_size();
        match event {
            WindowEvent::CursorMoved { position, .. } if !self.pointer_locked => {
                let pt = position.to_logical::<f32>(gpu.window.scale_factor());
                if let Some((x_norm, y_norm)) = gpu.video_pass.map_point_to_video_norm(
                    pt.x,
                    pt.y,
                    logical_win.width,
                    logical_win.height,
                ) {
                    client
                        .session
                        .send_pointer_datagram(PointerDatagram::MoveNormalized { x_norm, y_norm });
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = *state == ElementState::Pressed;
                if !self.pointer_locked
                    && pressed
                    && self
                        .cursor_position
                        .is_some_and(|pos| self.is_cursor_over_hud(pos))
                {
                    return;
                }
                if let Some(remote_btn) = winit_iced::to_remote_mouse_button(*button) {
                    client
                        .session
                        .send_desktop_control(DesktopControlInput::MouseButton {
                            button: remote_btn,
                            pressed,
                        });
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => ((*x * 15.0) as i16, (*y * 15.0) as i16),
                    MouseScrollDelta::PixelDelta(pos) => {
                        let l = pos.to_logical::<f32>(gpu.window.scale_factor());
                        (
                            l.x.clamp(-1000.0, 1000.0) as i16,
                            l.y.clamp(-1000.0, 1000.0) as i16,
                        )
                    }
                };
                if dx != 0 || dy != 0 {
                    client
                        .session
                        .send_pointer_datagram(PointerDatagram::Wheel {
                            delta_x: dx,
                            delta_y: dy,
                        });
                }
            }
            WindowEvent::KeyboardInput { event: key_ev, .. } if !key_ev.repeat => {
                let pressed = key_ev.state == ElementState::Pressed;
                if self.ui_state.key_click_map {
                    let mapped_btn = match (key_ev.physical_key, &key_ev.logical_key) {
                        (PhysicalKey::Code(KeyCode::Period), _) => Some(RemoteMouseButton::Left),
                        (PhysicalKey::Code(KeyCode::Slash), _) => Some(RemoteMouseButton::Right),
                        (_, WinitKey::Character(s)) if s.as_str() == "." => {
                            Some(RemoteMouseButton::Left)
                        }
                        (_, WinitKey::Character(s)) if s.as_str() == "/" => {
                            Some(RemoteMouseButton::Right)
                        }
                        _ => None,
                    };
                    if let Some(button) = mapped_btn {
                        client
                            .session
                            .send_desktop_control(DesktopControlInput::MouseButton {
                                button,
                                pressed,
                            });
                        return;
                    }
                }
                if let Some(remote_key) = winit_iced::to_remote_key(&key_ev.logical_key) {
                    client
                        .session
                        .send_desktop_control(DesktopControlInput::Key {
                            key: remote_key,
                            pressed,
                        });
                }
            }
            _ => {}
        }
    }

    fn pump_background(&mut self) -> bool {
        let mut dirty = false;

        if let Some(gpu) = &self.gpu {
            self.window_focused = gpu.window.has_focus();
        }

        // 1. Poll physical gamepad at 250Hz.
        let controller_name = self.gamepad_reader.active_controller_name();
        if controller_name != self.ui_state.local_controller_name {
            self.ui_state.local_controller_name = controller_name;
            dirty = true;
        }
        if let Some(state) = self.gamepad_reader.poll()
            && let Some(client) = &self.client_runtime
        {
            client.session.send_gamepad_state(state);
        }

        // 2. Poll mDNS discovery updates.
        while let Ok(ev) = self.discovery_rx.try_recv() {
            match ev {
                DiscoveryEvent::HostUpsert(host) => {
                    self.ui_state
                        .discovered_hosts
                        .insert(host.fullname.clone(), host);
                    dirty = true;
                }
                DiscoveryEvent::HostRemoved(fullname) => {
                    self.ui_state.discovered_hosts.remove(&fullname);
                    dirty = true;
                }
            }
        }

        // 3. Poll pending async connection result.
        if let Some(rx) = &mut self.pending_connect_rx
            && let Ok(result) = rx.try_recv()
        {
            self.pending_connect_rx = None;
            match result {
                Ok((session, events_rx, frame_rx, audio_player)) => {
                    self.ui_state.notice = UiNotice::None;
                    self.client_runtime = Some(ActiveClientRuntime {
                        session,
                        events_rx,
                        frame_rx,
                        audio_player,
                    });
                    dirty = true;
                }
                Err(err) => {
                    self.ui_state.notice = UiNotice::Error(format!("{err:#}"));
                    dirty = true;
                }
            }
        }

        // 4. Poll active Host events.
        if let Some(host) = &mut self.host_runtime {
            while let Ok(ev) = host.events_rx.try_recv() {
                match ev {
                    HostEvent::ClientConnected(info) => {
                        host.force_idr_flag.store(true, Ordering::Relaxed);
                        if let Some(slot) = info.player_slot {
                            self.virtual_pad_mgr.attach_slot(slot);
                            self.ui_state.virtual_pad_backend =
                                self.virtual_pad_mgr.backend().clone();
                        }
                        self.ui_state.connected_clients.insert(info.peer_id, info);
                        dirty = true;
                    }
                    HostEvent::ClientDisconnected {
                        peer_id,
                        player_slot,
                    } => {
                        self.ui_state.connected_clients.remove(&peer_id);
                        if let Some(slot) = player_slot {
                            self.virtual_pad_mgr.detach_slot(slot);
                        }
                        dirty = true;
                    }
                    HostEvent::GamepadInput {
                        player_slot, state, ..
                    } => {
                        if let Some(slot) = player_slot {
                            self.virtual_pad_mgr.apply_input(slot, state);
                        }
                    }
                    HostEvent::PointerInput { event, .. } => {
                        let bounds = host
                            .target_rect
                            .lock()
                            .ok()
                            .and_then(|g| *g)
                            .map(|r| (r.x, r.y, r.width, r.height));
                        self.desktop_injector.apply_pointer(event, bounds);
                    }
                    HostEvent::DesktopControl { event, .. } => {
                        self.desktop_injector.apply_control(event);
                    }
                    HostEvent::KeyframeRequested => {
                        host.force_idr_flag.store(true, Ordering::Relaxed);
                    }
                }
            }
        }

        // 5. Poll active Client events & latest decoded video frame.
        let mut should_leave = false;
        if let Some(client) = &mut self.client_runtime {
            while let Ok(ev) = client.events_rx.try_recv() {
                match ev {
                    ClientEvent::Connected {
                        capabilities,
                        assigned_player_slot,
                        ..
                    } => {
                        self.ui_state.active_stream = Some(ActiveStreamInfo {
                            assigned_player_slot,
                            telemetry: ClientTelemetry::default(),
                            overlay_visible: false,
                            play_audio: true,
                            send_mouse_keyboard: capabilities.mouse_keyboard,
                        });
                        apply_window_mode(self.gpu.as_ref(), true);
                        client
                            .session
                            .send_gamepad_state(self.gamepad_reader.latest_state());
                        dirty = true;
                    }
                    ClientEvent::Rumble(rumble) => {
                        self.gamepad_reader.apply_rumble(rumble);
                    }
                    ClientEvent::Telemetry(t) => {
                        if let Some(stream) = &mut self.ui_state.active_stream {
                            stream.telemetry = t;
                            dirty = true;
                        }
                    }
                    ClientEvent::Disconnected(_) => {
                        should_leave = true;
                    }
                }
            }

            if client.frame_rx.has_changed().unwrap_or(false)
                && let (Some(gpu), Some(frame)) = (
                    self.gpu.as_mut(),
                    client.frame_rx.borrow_and_update().clone(),
                )
            {
                gpu.video_pass.upload_frame(&gpu.device, &gpu.queue, &frame);
                dirty = true;
            }
        }

        if should_leave {
            self.disconnect_client(UiNotice::None);
            dirty = true;
        } else {
            self.sync_pointer_lock();
        }

        dirty
    }

    fn render_frame(&mut self) {
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };

        let frame = match gpu.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                gpu.surface.configure(&gpu.device, &gpu.surface_config);
                return;
            }
            Err(err) => {
                warn!("wgpu surface acquire error: {err}");
                return;
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let cursor = self
            .cursor_position
            .map_or(mouse::Cursor::Unavailable, mouse::Cursor::Available);

        let mut messages = Vec::new();
        let logical_size = gpu.viewport.logical_size();
        let cache = gpu.ui_cache.take().unwrap_or_default();

        {
            let mut ui = UserInterface::build(
                self.ui_state.view(),
                logical_size,
                cache,
                &mut gpu.iced_renderer,
            );
            let _ = ui.update(
                &self.pending_iced_events,
                cursor,
                &mut gpu.iced_renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            ui.draw(
                &mut gpu.iced_renderer,
                &self.theme,
                &renderer::Style {
                    text_color: Color::WHITE,
                },
                cursor,
            );
            gpu.ui_cache = Some(ui.into_cache());
        }
        self.pending_iced_events.clear();

        if self.ui_state.active_stream.is_some() {
            gpu.video_pass.draw(
                &gpu.device,
                &gpu.queue,
                &view,
                gpu.surface_config.width,
                gpu.surface_config.height,
            );
            gpu.iced_renderer
                .present(None, gpu.surface_config.format, &view, &gpu.viewport);
        } else {
            gpu.iced_renderer.present(
                Some(Color::from_rgb(0.067, 0.075, 0.094)),
                gpu.surface_config.format,
                &view,
                &gpu.viewport,
            );
        }

        frame.present();

        if !messages.is_empty() {
            for msg in messages {
                self.handle_message(msg);
            }
            if let Some(gpu) = &self.gpu {
                gpu.window.request_redraw();
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_host_capture_encode_loop(
    mut current_preset: CapturePreset,
    initial_target: CaptureTarget,
    mut target_watch_rx: watch::Receiver<(CapturePreset, CaptureTarget)>,
    audio_tx: Option<AudioChunkSender>,
    audio_enabled_flag: Arc<AtomicBool>,
    target_rect: SharedTargetRect,
    cfg: StreamConfig,
    server: HostServer,
    rt_handle: tokio::runtime::Handle,
    stop_flag: Arc<AtomicBool>,
    force_idr_flag: Arc<AtomicBool>,
) {
    let mut capturer = open_capturer_for_target(
        current_preset,
        &initial_target,
        audio_tx.clone(),
        audio_enabled_flag.clone(),
        target_rect.clone(),
    );

    let mut h264_encoder = if cfg.codec == VideoCodec::H264 {
        match H264StreamEncoder::new(cfg.width, cfg.height, cfg.target_fps, cfg.bitrate_kbps) {
            Ok(enc) => Some(enc),
            Err(err) => {
                warn!("H.264 encoder init failed ({err:#})");
                None
            }
        }
    } else {
        None
    };

    let frame_period = Duration::from_micros(1_000_000 / u64::from(cfg.target_fps.max(1)));
    let mut session_frame_id: u64 = 0;

    while !stop_flag.load(Ordering::Relaxed) {
        let tick_start = Instant::now();

        // Live target or quality switch without disconnecting any connected players!
        if target_watch_rx.has_changed().unwrap_or(false) {
            let (next_preset, next_target) = target_watch_rx.borrow_and_update().clone();
            // Drop previous OS capture stream cleanly before opening the replacement stream.
            drop(capturer);
            capturer = open_capturer_for_target(
                next_preset,
                &next_target,
                audio_tx.clone(),
                audio_enabled_flag.clone(),
                target_rect.clone(),
            );
            if next_preset != current_preset {
                current_preset = next_preset;
                if cfg.codec == VideoCodec::H264 {
                    let (w, h) = current_preset.dimensions();
                    if let Ok(new_enc) = H264StreamEncoder::new(
                        w,
                        h,
                        current_preset.fps(),
                        current_preset.bitrate_kbps(),
                    ) {
                        h264_encoder = Some(new_enc);
                    }
                }
            }
            force_idr_flag.store(true, Ordering::Relaxed);
        }

        if !server.has_connected_peers_blocking() {
            std::thread::sleep(Duration::from_millis(16));
            continue;
        }

        let Ok(mut yuv) = capturer.next_frame() else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };

        session_frame_id = session_frame_id.wrapping_add(1);
        yuv.frame_id = session_frame_id;

        if let Some(enc) = h264_encoder.as_mut() {
            if force_idr_flag.swap(false, Ordering::Relaxed) {
                enc.request_idr();
            }
            let enc_start = Instant::now();
            match enc.encode(&yuv) {
                Ok(Some(au)) => {
                    let enc_us = enc_start.elapsed().as_micros().min(u16::MAX as u128) as u16;
                    let srv = server.clone();
                    let bytes = au.annex_b;
                    let is_key = au.is_keyframe;
                    rt_handle.spawn(async move {
                        srv.broadcast_video_frame(
                            yuv.frame_id,
                            yuv.capture_timestamp_us,
                            enc_us,
                            yuv.width as u16,
                            yuv.height as u16,
                            is_key,
                            VideoCodec::H264,
                            &bytes,
                        )
                        .await;
                    });
                }
                Ok(None) => {}
                Err(err) => {
                    warn!("H.264 encode frame error: {err:#}");
                }
            }
        } else {
            let bytes = yuv.to_contiguous_bytes();
            let srv = server.clone();
            rt_handle.spawn(async move {
                srv.broadcast_video_frame(
                    yuv.frame_id,
                    yuv.capture_timestamp_us,
                    80,
                    yuv.width as u16,
                    yuv.height as u16,
                    true,
                    VideoCodec::RawYuv420pTest,
                    &bytes,
                )
                .await;
            });
        }

        let elapsed = tick_start.elapsed();
        if elapsed < frame_period {
            std::thread::sleep(frame_period - elapsed);
        }
    }
}

impl ApplicationHandler for SharprayApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        #[cfg(target_os = "macos")]
        set_macos_dock_icon();

        #[allow(unused_mut)]
        let mut attrs = WindowAttributes::default()
            .with_title("Sharpray")
            .with_window_icon(load_app_window_icon())
            .with_inner_size(LOBBY_DEFAULT_SIZE)
            .with_min_inner_size(LOBBY_MIN_SIZE)
            .with_max_inner_size(LOBBY_MAX_SIZE);

        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs = attrs
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true);
        }

        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
            attrs = attrs
                .with_decorations(false)
                .with_undecorated_shadow(true)
                .with_corner_preference(CornerPreference::Round);
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            attrs = attrs.with_decorations(false);
        }

        match event_loop.create_window(attrs) {
            Ok(win) => {
                let win = Arc::new(win);
                match self
                    .rt
                    .block_on(GpuContext::new(win.clone(), self.default_font))
                {
                    Ok(ctx) => {
                        self.gpu = Some(ctx);
                        win.request_redraw();
                    }
                    Err(err) => {
                        error!("Failed to initialize wgpu context: {err:#}");
                        event_loop.exit();
                    }
                }
            }
            Err(err) => {
                error!("Failed to create window: {err}");
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match &event {
            WindowEvent::CloseRequested => {
                self.disconnect_client(UiNotice::None);
                self.stop_hosting();
                event_loop.exit();
                return;
            }
            WindowEvent::Focused(focused) => {
                self.window_focused = *focused;
                self.sync_pointer_lock();
            }
            WindowEvent::Resized(size) => {
                if let Some(gpu) = self.gpu.as_mut() {
                    let scale = gpu.window.scale_factor();
                    gpu.resize(size.width, size.height, scale);
                    gpu.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(gpu) = self.gpu.as_mut() {
                    let size = gpu.window.inner_size();
                    gpu.resize(size.width, size.height, *scale_factor);
                    gpu.window.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(gpu) = &self.gpu {
                    let logical = position.to_logical::<f32>(gpu.window.scale_factor());
                    let pos = Point::new(logical.x, logical.y);
                    self.cursor_position = Some(pos);

                    #[cfg(not(target_os = "macos"))]
                    if !self.pointer_locked && !gpu.window.is_maximized() {
                        let win_size = gpu.viewport.logical_size();
                        let icon = resize_direction_at(pos, win_size)
                            .map_or(CursorIcon::Default, resize_cursor_icon);
                        gpu.window.set_cursor(icon);
                    }
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = winit_iced::convert_modifiers(mods.state());
            }
            WindowEvent::KeyboardInput { event: key_ev, .. }
                if key_ev.state == ElementState::Pressed && !key_ev.repeat =>
            {
                if key_ev.logical_key == WinitKey::Named(NamedKey::F10) {
                    self.handle_message(Message::ToggleOverlayHud);
                    if let Some(gpu) = &self.gpu {
                        gpu.window.request_redraw();
                    }
                    return;
                }
                if key_ev.logical_key == WinitKey::Named(NamedKey::F9) {
                    if let Some(stream) = &self.ui_state.active_stream {
                        let next = !stream.send_mouse_keyboard;
                        self.handle_message(Message::SetClientSendMouseKeyboard(next));
                    }
                    if let Some(gpu) = &self.gpu {
                        gpu.window.request_redraw();
                    }
                    return;
                }
                if key_ev.logical_key == WinitKey::Named(NamedKey::F8)
                    && self.ui_state.active_stream.is_some()
                {
                    let next = !self.ui_state.key_click_map;
                    self.handle_message(Message::SetKeyClickMap(next));
                    if let Some(gpu) = &self.gpu {
                        gpu.window.request_redraw();
                    }
                    return;
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => {
                #[cfg(not(target_os = "macos"))]
                if !self.pointer_locked
                    && *button == MouseButton::Left
                    && let (Some(pos), Some(gpu)) = (self.cursor_position, &self.gpu)
                {
                    let win_size = gpu.viewport.logical_size();
                    if !gpu.window.is_maximized()
                        && let Some(dir) = resize_direction_at(pos, win_size)
                    {
                        let _ = gpu.window.drag_resize_window(dir);
                        return;
                    }
                    let right_reserved = if self.ui_state.active_stream.is_some() {
                        CAPTION_BUTTONS_WIDTH + STREAM_HUD_RIGHT_CONTROLS_WIDTH
                    } else {
                        CAPTION_BUTTONS_WIDTH
                    };
                    if pos.y <= TITLEBAR_HEIGHT && pos.x < (win_size.width - right_reserved) {
                        let _ = gpu.window.drag_window();
                        return;
                    }
                }
                #[cfg(target_os = "macos")]
                let _ = button;

                let over_hud = !self.pointer_locked
                    && self
                        .cursor_position
                        .is_some_and(|pos| self.is_cursor_over_hud(pos));
                if !over_hud {
                    self.ui_state.settings_popover_open = false;
                    if let Some(stream) = &mut self.ui_state.active_stream
                        && stream.overlay_visible
                        && stream.send_mouse_keyboard
                    {
                        stream.overlay_visible = false;
                    }
                    if self.should_lock_pointer() {
                        self.apply_pointer_lock(true);
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_frame();
                return;
            }
            _ => {}
        }

        self.try_forward_desktop_event(&event);

        if self.pointer_locked {
            return;
        }

        if let Some(gpu) = &self.gpu
            && let Some(iced_ev) =
                winit_iced::convert_window_event(&event, gpu.window.scale_factor(), self.modifiers)
        {
            self.pending_iced_events.push(iced_ev);
            gpu.window.request_redraw();
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if !self.pointer_locked {
            return;
        }
        let DeviceEvent::MouseMotion { delta: (dx, dy) } = event else {
            return;
        };
        if let Some(until) = self.warp_settled_at {
            if Instant::now() < until && (dx.abs() > 80.0 || dy.abs() > 80.0) {
                // Ignore the synthetic jump delta generated by `set_cursor_position(center)`.
                self.warp_settled_at = None;
                return;
            }
            if Instant::now() >= until {
                self.warp_settled_at = None;
            }
        }
        let Some(client) = &self.client_runtime else {
            return;
        };

        let sens = f64::from(self.ui_state.mouse_sensitivity);
        let acc_x = self.rel_mouse_rem_x + dx * sens;
        let acc_y = self.rel_mouse_rem_y + dy * sens;
        let step_x = acc_x.trunc();
        let step_y = acc_y.trunc();
        self.rel_mouse_rem_x = acc_x - step_x;
        self.rel_mouse_rem_y = acc_y - step_y;

        let ix = step_x.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        let iy = step_y.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        if ix != 0 || iy != 0 {
            client
                .session
                .send_pointer_datagram(PointerDatagram::MoveRelative { dx: ix, dy: iy });
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        #[cfg(not(target_os = "macos"))]
        if self.exit_requested {
            event_loop.exit();
            return;
        }
        let dirty = self.pump_background();
        if (dirty || !self.pending_iced_events.is_empty())
            && let Some(gpu) = &self.gpu
        {
            gpu.window.request_redraw();
        }

        let poll_interval = if self.client_runtime.is_some() || self.host_runtime.is_some() {
            Duration::from_millis(4)
        } else {
            Duration::from_millis(33)
        };
        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + poll_interval));
    }
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "sharpray=info,info".into()),
        )
        .init();

    let default_font = configure_native_ui_font();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .build()?;

    let event_loop = EventLoop::new()?;
    let mut app = SharprayApp::new(rt, default_font);
    event_loop.run_app(&mut app)?;
    Ok(())
}

impl Drop for SharprayApp {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        macos_cursor::unlock_and_show(&mut self.macos_cg_cursor_hidden);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_app_window_icon_decodes() {
        assert!(load_app_window_icon().is_some());
    }
}
