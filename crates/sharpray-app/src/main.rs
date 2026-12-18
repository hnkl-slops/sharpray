#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Sharpray native desktop entry point.
//!
//! Custom `winit` + `wgpu` low-latency swapchain loop with two-pass rendering:
//! 1. Direct WGSL YUV420P video frame render pass (`YuvVideoPass`)
//! 2. `iced_wgpu` + `iced_runtime::UserInterface` UI / translucent HUD overlay pass

mod i18n;
mod ui;
mod video_pass;
mod winit_iced;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use iced_core::keyboard::Modifiers;
use iced_core::mouse;
use iced_core::{Color, Point, Size, Theme, clipboard, renderer};
use iced_graphics::{Shell, Viewport};
use iced_runtime::user_interface::{self, UserInterface};
use sharpray_capture::{Yuv420pFrame, open_best_capturer};
use sharpray_codec::{H264StreamEncoder, load_or_download_openh264};
use sharpray_discovery::{
    DiscoveryEvent, LanDiscovery, detect_primary_lan_ip, local_machine_name,
};
use sharpray_input::{DesktopInputInjector, PhysicalGamepadReader, VirtualGamepadManager};
use sharpray_net::{ClientEvent, ClientSession, ClientTelemetry, HostEvent, HostServer};
use sharpray_protocol::{
    DEFAULT_QUIC_PORT, DesktopControlInput, HostCapabilities, PointerDatagram, StreamConfig,
    VideoCodec,
};
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};
use ui::{ActiveStreamInfo, AppUiState, HUD_SAFE_RECT_HEIGHT, HUD_SAFE_RECT_WIDTH, Message};
use video_pass::YuvVideoPass;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WinitKey, NamedKey};
use winit::window::{Window, WindowAttributes, WindowId};

use i18n::{Locale, StatusBanner};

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
    async fn new(window: Arc<Window>) -> anyhow::Result<Self> {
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
        let iced_renderer =
            iced_wgpu::Renderer::new(engine, iced_core::Font::DEFAULT, iced_core::Pixels(15.0));

        info!(
            "Initialized wgpu ({:?}, format={:?}, present_mode={:?}, max_frame_latency=1)",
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
}

struct ActiveClientRuntime {
    session: ClientSession,
    events_rx: mpsc::UnboundedReceiver<ClientEvent>,
    frame_rx: watch::Receiver<Option<Arc<Yuv420pFrame>>>,
}

struct SharprayApp {
    rt: tokio::runtime::Runtime,
    gpu: Option<GpuContext>,
    theme: Theme,
    ui_state: AppUiState,

    // Input & iced state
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
    pending_connect_rx: Option<
        mpsc::UnboundedReceiver<
            anyhow::Result<(
                ClientSession,
                mpsc::UnboundedReceiver<ClientEvent>,
                watch::Receiver<Option<Arc<Yuv420pFrame>>>,
            )>,
        >,
    >,
}

impl SharprayApp {
    fn new(rt: tokio::runtime::Runtime) -> Self {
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
            gpu: None,
            theme: Theme::TokyoNight,
            ui_state,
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

    fn handle_message(&mut self, msg: Message) {
        match msg {
            Message::ToggleLanguage => {
                self.ui_state.locale = self.ui_state.locale.toggle();
            }
            Message::SelectCapturePreset(preset) => {
                if self.ui_state.capture_preset != preset {
                    self.ui_state.capture_preset = preset;
                    if self.host_runtime.is_some() {
                        self.stop_hosting();
                        self.start_hosting();
                    }
                }
            }
            Message::ToggleHostAllowMouseKeyboard => {
                self.ui_state.host_allow_mouse_keyboard = !self.ui_state.host_allow_mouse_keyboard;
                self.desktop_injector
                    .set_enabled(self.ui_state.host_allow_mouse_keyboard);
            }
            Message::StartHosting => self.start_hosting(),
            Message::StopHosting => self.stop_hosting(),
            Message::ManualAddressChanged(val) => {
                self.ui_state.manual_addr_input = val;
            }
            Message::ConnectManual => {
                match self.ui_state.manual_addr_input.trim().parse::<SocketAddr>() {
                    Ok(addr) => self.begin_connect(addr),
                    Err(err) => {
                        self.ui_state.status_banner = StatusBanner::InvalidAddress {
                            input: self.ui_state.manual_addr_input.clone(),
                            err: err.to_string(),
                        };
                    }
                }
            }
            Message::ConnectDiscovered(addr) => self.begin_connect(addr),
            Message::DisconnectStream => self.disconnect_client(StatusBanner::Disconnected),
            Message::ToggleOverlayHud => {
                if let Some(stream) = &mut self.ui_state.active_stream {
                    stream.overlay_visible = !stream.overlay_visible;
                }
            }
            Message::ToggleClientSendMouseKeyboard => {
                if let Some(stream) = &mut self.ui_state.active_stream {
                    stream.send_mouse_keyboard = !stream.send_mouse_keyboard;
                }
            }
        }
    }

    fn start_hosting(&mut self) {
        if self.host_runtime.is_some() {
            return;
        }
        let preset = self.ui_state.capture_preset;
        let (width, height) = preset.dimensions();
        let target_fps = preset.fps();
        let bitrate_kbps = preset.bitrate_kbps();

        // Check/download Cisco OpenH264 v2.6.0 shared library; fall back cleanly to low-res raw stream if offline.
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
            warn!("OpenH264 library unavailable; falling back to 320x180 raw test transport");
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

                let thread_stop = stop_flag.clone();
                let thread_idr = force_idr_flag.clone();
                let bcast_server = server.clone();
                let rt_handle = self.rt.handle().clone();

                let capturer = open_best_capturer(preset);
                let cap_label = capturer.backend_label();
                let codec_label = if h264_ready { "H.264" } else { "RawTest" };
                self.ui_state.host_pipeline_summary =
                    format!("{cap_label} • {}x{} • {codec_label}", cfg.width, cfg.height);

                std::thread::Builder::new()
                    .name("sharpray-capture-encode".into())
                    .spawn(move || {
                        run_host_capture_encode_loop(
                            capturer,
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
                self.ui_state.status_banner = StatusBanner::HostingLive { port: bound.port() };
                self.host_runtime = Some(ActiveHostRuntime {
                    server,
                    events_rx,
                    stop_flag,
                    force_idr_flag,
                });
            }
            Err(err) => {
                error!("Failed to start Sharpray host: {err:#}");
                self.ui_state.status_banner = StatusBanner::HostBindFailed(err.to_string());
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
        self.ui_state.host_slot_inputs.clear();
        self.ui_state.status_banner = StatusBanner::StoppedHosting;
    }

    fn begin_connect(&mut self, addr: SocketAddr) {
        self.disconnect_client(StatusBanner::Connecting(addr));
        self.ui_state.status_banner = StatusBanner::Connecting(addr);
        let client_name = self.ui_state.machine_name.clone();
        let (tx, rx) = mpsc::unbounded_channel();
        self.pending_connect_rx = Some(rx);

        self.rt.spawn(async move {
            let res = ClientSession::connect(addr, client_name, true).await;
            let _ = tx.send(res);
        });
    }

    fn disconnect_client(&mut self, banner: StatusBanner) {
        if let Some(client) = self.client_runtime.take() {
            client.session.disconnect();
        }
        self.pending_connect_rx = None;
        self.ui_state.active_stream = None;
        self.ui_state.status_banner = banner;
    }

    fn is_cursor_over_hud(&self, pos: Point) -> bool {
        let Some(stream) = &self.ui_state.active_stream else {
            return false;
        };
        if stream.overlay_visible {
            pos.x <= HUD_SAFE_RECT_WIDTH && pos.y <= HUD_SAFE_RECT_HEIGHT
        } else {
            pos.x <= 140.0 && pos.y <= 52.0
        }
    }

    /// Forwards mouse/keyboard events to the connected host when client Mouse/Key sharing is enabled.
    fn try_forward_desktop_event(&self, event: &WindowEvent) {
        let (Some(stream), Some(client), Some(gpu)) = (
            &self.ui_state.active_stream,
            &self.client_runtime,
            &self.gpu,
        ) else {
            return;
        };
        if !stream.send_mouse_keyboard {
            return;
        }

        let logical_win = gpu.viewport.logical_size();
        match event {
            WindowEvent::CursorMoved { position, .. } => {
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
                // Do not forward presses that land on the top-left HUD bar itself.
                if pressed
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
                        (l.x.clamp(-1000.0, 1000.0) as i16, l.y.clamp(-1000.0, 1000.0) as i16)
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
                if let Some(remote_key) = winit_iced::to_remote_key(&key_ev.logical_key) {
                    client
                        .session
                        .send_desktop_control(DesktopControlInput::Key {
                            key: remote_key,
                            pressed: key_ev.state == ElementState::Pressed,
                        });
                }
            }
            _ => {}
        }
    }

    fn pump_background(&mut self) -> bool {
        let mut dirty = false;

        // 1. Poll physical gamepad at 250Hz.
        let controller_name = self.gamepad_reader.active_controller_name();
        if controller_name != self.ui_state.local_controller_name {
            self.ui_state.local_controller_name = controller_name;
            dirty = true;
        }
        if let Some(state) = self.gamepad_reader.poll() {
            self.ui_state.local_gamepad_state = state;
            if let Some(client) = &self.client_runtime {
                client.session.send_gamepad_state(state);
            }
            dirty = true;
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
        if let Some(rx) = &mut self.pending_connect_rx {
            if let Ok(result) = rx.try_recv() {
                self.pending_connect_rx = None;
                match result {
                    Ok((session, events_rx, frame_rx)) => {
                        self.client_runtime = Some(ActiveClientRuntime {
                            session,
                            events_rx,
                            frame_rx,
                        });
                        dirty = true;
                    }
                    Err(err) => {
                        self.ui_state.status_banner =
                            StatusBanner::ConnectionFailed(err.to_string());
                        dirty = true;
                    }
                }
            }
        }

        // 4. Poll active Host events (client joins, gamepad datagrams, mouse/keyboard forwarding, IDR requests).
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
                        self.ui_state.status_banner = StatusBanner::ClientJoined {
                            name: info.name.clone(),
                            addr: info.addr,
                        };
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
                            self.ui_state.host_slot_inputs.remove(&slot);
                        }
                        dirty = true;
                    }
                    HostEvent::GamepadInput {
                        player_slot, state, ..
                    } => {
                        if let Some(slot) = player_slot {
                            self.virtual_pad_mgr.apply_input(slot, state);
                            self.ui_state.host_slot_inputs.insert(slot, state);
                            dirty = true;
                        }
                    }
                    HostEvent::PointerInput { event, .. } => {
                        self.desktop_injector.apply_pointer(event);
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

        // 5. Poll active Client events & latest decoded video frame watch channel.
        let mut disconnect_reason = None;
        if let Some(client) = &mut self.client_runtime {
            while let Ok(ev) = client.events_rx.try_recv() {
                match ev {
                    ClientEvent::Connected {
                        host_name,
                        host_os,
                        capabilities,
                        assigned_player_slot,
                        ..
                    } => {
                        self.ui_state.active_stream = Some(ActiveStreamInfo {
                            host_name,
                            host_os,
                            host_virtual_pad: capabilities.virtual_gamepad,
                            assigned_player_slot,
                            telemetry: ClientTelemetry::default(),
                            overlay_visible: true,
                            send_mouse_keyboard: capabilities.mouse_keyboard,
                        });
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
                    ClientEvent::Disconnected(reason) => {
                        disconnect_reason = Some(reason);
                    }
                }
            }

            if client.frame_rx.has_changed().unwrap_or(false) {
                if let (Some(gpu), Some(frame)) =
                    (self.gpu.as_mut(), client.frame_rx.borrow_and_update().clone())
                {
                    gpu.video_pass
                        .upload_frame(&gpu.device, &gpu.queue, &frame);
                    dirty = true;
                }
            }
        }

        if let Some(reason) = disconnect_reason {
            self.disconnect_client(StatusBanner::StreamEnded(reason));
            dirty = true;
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
            // Pass 1: Direct WGSL YUV420P video frame render to swapchain.
            gpu.video_pass.draw(
                &gpu.device,
                &gpu.queue,
                &view,
                gpu.surface_config.width,
                gpu.surface_config.height,
            );
            // Pass 2: Composite `iced_wgpu` translucent HUD overlay with `clear_color = None`.
            gpu.iced_renderer
                .present(None, gpu.surface_config.format, &view, &gpu.viewport);
        } else {
            gpu.iced_renderer.present(
                Some(Color::from_rgb(0.045, 0.055, 0.085)),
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

fn run_host_capture_encode_loop(
    mut capturer: Box<dyn sharpray_capture::ScreenCapturer>,
    cfg: StreamConfig,
    server: HostServer,
    rt_handle: tokio::runtime::Handle,
    stop_flag: Arc<AtomicBool>,
    force_idr_flag: Arc<AtomicBool>,
) {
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

    while !stop_flag.load(Ordering::Relaxed) {
        let tick_start = Instant::now();

        if !server.has_connected_peers_blocking() {
            std::thread::sleep(Duration::from_millis(16));
            continue;
        }

        let Ok(yuv) = capturer.next_frame() else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };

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
        let attrs = WindowAttributes::default()
            .with_title("Sharpray")
            .with_inner_size(LogicalSize::new(1140.0, 700.0))
            .with_min_inner_size(LogicalSize::new(860.0, 540.0));

        match event_loop.create_window(attrs) {
            Ok(win) => {
                let win = Arc::new(win);
                match self.rt.block_on(GpuContext::new(win.clone())) {
                    Ok(ctx) => {
                        self.ui_state.present_mode_label =
                            format!("{:?}", ctx.surface_config.present_mode);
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
                self.disconnect_client(StatusBanner::Disconnected);
                self.stop_hosting();
                event_loop.exit();
                return;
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
                    self.cursor_position = Some(Point::new(logical.x, logical.y));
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
                    self.handle_message(Message::ToggleClientSendMouseKeyboard);
                    if let Some(gpu) = &self.gpu {
                        gpu.window.request_redraw();
                    }
                    return;
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_frame();
                return;
            }
            _ => {}
        }

        // Forward mouse & keyboard input to the remote host when streaming with Mouse/Key enabled.
        self.try_forward_desktop_event(&event);

        if let Some(gpu) = &self.gpu {
            if let Some(iced_ev) = winit_iced::convert_window_event(
                &event,
                gpu.window.scale_factor(),
                self.modifiers,
            ) {
                self.pending_iced_events.push(iced_ev);
                gpu.window.request_redraw();
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let dirty = self.pump_background();
        if dirty || !self.pending_iced_events.is_empty() {
            if let Some(gpu) = &self.gpu {
                gpu.window.request_redraw();
            }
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

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .build()?;

    let event_loop = EventLoop::new()?;
    let mut app = SharprayApp::new(rt);
    event_loop.run_app(&mut app)?;
    Ok(())
}
