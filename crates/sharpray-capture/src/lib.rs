//! Cross-platform screen & single-window capture for Sharpray:
//! - macOS: `ScreenCaptureKit` 60fps Display / Desktop-Independent Window video + game audio
//! - Windows: `Windows.Graphics.Capture` (D3D11) 60fps Display / `HWND` Window video
//! - Linux: `xcap` (`PipeWire` / `XCB`) Display & X11 Window video
//!
//! Includes single-pass aspect-preserving downscaling + RGBA/BGRA -> Planar BT.709 YUV420P conversion.

#[cfg(target_os = "macos")]
mod macos_sck;
#[cfg(target_os = "windows")]
mod windows_wgc;

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
#[cfg(not(target_os = "macos"))]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(not(target_os = "macos"))]
use tracing::info;
use tracing::warn;
use xcap::Window as XcapWindow;
#[cfg(not(target_os = "macos"))]
use xcap::{FrameBufferPool, FrameReceiver, Monitor, VideoRecorder};

pub type AudioChunkSender = SyncSender<Vec<i16>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

pub type SharedTargetRect = Arc<Mutex<Option<TargetScreenRect>>>;

pub fn new_shared_target_rect() -> SharedTargetRect {
    Arc::new(Mutex::new(None))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CaptureTarget {
    #[default]
    PrimaryDisplay,
    Window {
        id: u32,
        label: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareableWindow {
    pub id: u32,
    pub app_name: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
}

impl ShareableWindow {
    pub fn display_label(&self) -> String {
        let app = self.app_name.trim();
        let title = self.title.trim();
        let raw = if app.is_empty() {
            title.to_string()
        } else if title.is_empty() || title.eq_ignore_ascii_case(app) {
            app.to_string()
        } else if title.contains(app) {
            title.to_string()
        } else {
            format!("{app} — {title}")
        };
        truncate_chars(&raw, 48)
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Enumerates visible application/game windows eligible for window sharing, excluding Sharpray itself.
pub fn list_shareable_windows() -> Vec<ShareableWindow> {
    let own_pid = std::process::id();
    let Ok(windows) = XcapWindow::all() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for win in windows {
        if win.pid().ok() == Some(own_pid) {
            continue;
        }
        if win.is_minimized().unwrap_or(false) {
            continue;
        }
        let Ok(id) = win.id() else {
            continue;
        };
        let width = win.width().unwrap_or(0);
        let height = win.height().unwrap_or(0);
        if width < 140 || height < 90 {
            continue;
        }
        let app_name = win.app_name().unwrap_or_default().trim().to_string();
        let title = win.title().unwrap_or_default().trim().to_string();
        if title.is_empty() && app_name.is_empty() {
            continue;
        }
        if matches!(
            app_name.as_str(),
            "Window Server" | "Dock" | "Control Center" | "Notification Center" | "SystemUIServer"
        ) {
            continue;
        }

        out.push(ShareableWindow {
            id,
            app_name,
            title,
            width,
            height,
        });
    }
    out
}

pub fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

/// Planar YUV 4:2:0 video frame (even dimensions) ready for H.264 encoding or direct `wgpu` upload.
#[derive(Debug, Clone)]
pub struct Yuv420pFrame {
    pub frame_id: u64,
    pub capture_timestamp_us: u64,
    pub width: u32,
    pub height: u32,
    pub y_plane: Vec<u8>,
    pub u_plane: Vec<u8>,
    pub v_plane: Vec<u8>,
}

impl Yuv420pFrame {
    pub fn to_contiguous_bytes(&self) -> Vec<u8> {
        let mut out =
            Vec::with_capacity(self.y_plane.len() + self.u_plane.len() + self.v_plane.len());
        out.extend_from_slice(&self.y_plane);
        out.extend_from_slice(&self.u_plane);
        out.extend_from_slice(&self.v_plane);
        out
    }

    pub fn from_contiguous_bytes(
        frame_id: u64,
        capture_timestamp_us: u64,
        width: u32,
        height: u32,
        bytes: &[u8],
    ) -> Option<Self> {
        let y_len = (width * height) as usize;
        let uv_len = ((width / 2) * (height / 2)) as usize;
        if bytes.len() < y_len + uv_len * 2 {
            return None;
        }
        Some(Self {
            frame_id,
            capture_timestamp_us,
            width,
            height,
            y_plane: bytes[..y_len].to_vec(),
            u_plane: bytes[y_len..y_len + uv_len].to_vec(),
            v_plane: bytes[y_len + uv_len..y_len + uv_len * 2].to_vec(),
        })
    }
}

pub trait ScreenCapturer: Send {
    fn next_frame(&mut self) -> anyhow::Result<Yuv420pFrame>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePreset {
    Hd720p60,
    Fhd1080p60,
}

impl CapturePreset {
    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Hd720p60 => (1280, 720),
            Self::Fhd1080p60 => (1920, 1080),
        }
    }

    pub fn fps(self) -> u16 {
        60
    }

    pub fn bitrate_kbps(self) -> u32 {
        match self {
            Self::Hd720p60 => 12_000,
            Self::Fhd1080p60 => 22_000,
        }
    }
}

/// Primary monitor recorder powered by `xcap::VideoRecorder` (used on Windows & Linux).
#[cfg(not(target_os = "macos"))]
pub struct XcapMonitorCapturer {
    recorder: VideoRecorder,
    receiver: FrameReceiver,
    pool: FrameBufferPool,
    max_width: u32,
    max_height: u32,
    last_frame: Option<Yuv420pFrame>,
}

#[cfg(not(target_os = "macos"))]
unsafe impl Send for XcapMonitorCapturer {}

#[cfg(not(target_os = "macos"))]
impl XcapMonitorCapturer {
    pub fn try_new(preset: CapturePreset, target_rect: SharedTargetRect) -> anyhow::Result<Self> {
        let monitors = Monitor::all()?;
        let monitor = monitors
            .iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .or_else(|| monitors.first())
            .ok_or_else(|| anyhow::anyhow!("no display monitor found"))?;

        if let Ok(mut g) = target_rect.lock() {
            *g = None;
        }

        let pool = FrameBufferPool::new(3);
        let (max_width, max_height) = preset.dimensions();

        #[cfg(target_os = "windows")]
        let (recorder, receiver) = {
            use xcap::{OutputSize, VideoRecorderOptions};
            let opts = VideoRecorderOptions::default()
                .fps(u32::from(preset.fps()))
                .captures_cursor(true)
                .excludes_own_windows(false)
                .output_size(OutputSize::Logical)
                .channel_capacity(1)
                .buffer_pool(pool.clone());
            monitor.video_recorder_with_options(opts)?
        };

        #[cfg(not(target_os = "windows"))]
        let (recorder, receiver) = monitor.video_recorder()?;

        recorder.start()?;
        info!("Started native monitor screen capturer ({preset:?})");

        Ok(Self {
            recorder,
            receiver,
            pool,
            max_width,
            max_height,
            last_frame: None,
        })
    }
}

#[cfg(not(target_os = "macos"))]
impl Drop for XcapMonitorCapturer {
    fn drop(&mut self) {
        let _ = self.recorder.stop();
    }
}

#[cfg(not(target_os = "macos"))]
impl ScreenCapturer for XcapMonitorCapturer {
    fn next_frame(&mut self) -> anyhow::Result<Yuv420pFrame> {
        match self.receiver.recv_timeout(Duration::from_millis(32)) {
            Ok(raw_frame) => {
                let ts = now_micros();
                let yuv = rgba_to_scaled_yuv420p(
                    0,
                    ts,
                    raw_frame.width,
                    raw_frame.height,
                    &raw_frame.raw,
                    self.max_width,
                    self.max_height,
                );
                self.pool.recycle(raw_frame.raw);
                self.last_frame = Some(yuv.clone());
                Ok(yuv)
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if let Some(mut cached) = self.last_frame.clone() {
                    cached.capture_timestamp_us = now_micros();
                    Ok(cached)
                } else {
                    anyhow::bail!("waiting for initial screen frame")
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("screen capture stream disconnected")
            }
        }
    }
}

/// X11 single-window capturer powered by `xcap::Window` (used on Linux).
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
struct LinuxXcapWindowCapturer {
    window: XcapWindow,
    max_width: u32,
    max_height: u32,
    target_rect: SharedTargetRect,
    last_bounds_poll: std::time::Instant,
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
unsafe impl Send for LinuxXcapWindowCapturer {}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
impl LinuxXcapWindowCapturer {
    fn try_new(
        preset: CapturePreset,
        window_id: u32,
        label: &str,
        target_rect: SharedTargetRect,
    ) -> anyhow::Result<Self> {
        let windows = XcapWindow::all()?;
        let window = windows
            .into_iter()
            .find(|w| w.id().ok() == Some(window_id))
            .ok_or_else(|| anyhow::anyhow!("window '{label}' is no longer open"))?;

        if let (Ok(x), Ok(y), Ok(width), Ok(height)) =
            (window.x(), window.y(), window.width(), window.height())
            && width >= 2
            && height >= 2
            && let Ok(mut g) = target_rect.lock()
        {
            *g = Some(TargetScreenRect {
                x,
                y,
                width,
                height,
            });
        }

        let (max_width, max_height) = preset.dimensions();
        info!("Started Linux X11 window capturer ('{label}', id={window_id}, {preset:?})");
        Ok(Self {
            window,
            max_width,
            max_height,
            target_rect,
            last_bounds_poll: std::time::Instant::now(),
        })
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
impl ScreenCapturer for LinuxXcapWindowCapturer {
    fn next_frame(&mut self) -> anyhow::Result<Yuv420pFrame> {
        if self.last_bounds_poll.elapsed() >= Duration::from_millis(300) {
            self.last_bounds_poll = std::time::Instant::now();
            if let (Ok(x), Ok(y), Ok(width), Ok(height)) = (
                self.window.x(),
                self.window.y(),
                self.window.width(),
                self.window.height(),
            ) && width >= 2
                && height >= 2
                && let Ok(mut g) = self.target_rect.lock()
            {
                *g = Some(TargetScreenRect {
                    x,
                    y,
                    width,
                    height,
                });
            }
        }

        let img = self.window.capture_image()?;
        let w = img.width();
        let h = img.height();
        let raw = img.into_raw();
        Ok(rgba_to_scaled_yuv420p(
            0,
            now_micros(),
            w,
            h,
            &raw,
            self.max_width,
            self.max_height,
        ))
    }
}

/// Opens the native OS screen or single-window capturer for `target`, falling back to
/// `PrimaryDisplay` if a chosen window closed, or `SyntheticTestCapturer` on headless CI.
pub fn open_capturer_for_target(
    preset: CapturePreset,
    target: &CaptureTarget,
    audio_tx: Option<AudioChunkSender>,
    audio_enabled: Arc<AtomicBool>,
    target_rect: SharedTargetRect,
) -> Box<dyn ScreenCapturer> {
    let try_target = |tgt: &CaptureTarget| -> anyhow::Result<Box<dyn ScreenCapturer>> {
        #[cfg(target_os = "macos")]
        {
            let cap = macos_sck::MacSckCapturer::try_new(
                preset,
                tgt,
                audio_tx.clone(),
                audio_enabled.clone(),
                target_rect.clone(),
            )?;
            Ok(Box::new(cap))
        }

        #[cfg(target_os = "windows")]
        {
            let _ = (&audio_tx, &audio_enabled);
            match tgt {
                CaptureTarget::PrimaryDisplay => {
                    match windows_wgc::WindowsWgcWindowCapturer::try_new_primary_monitor(
                        preset,
                        target_rect.clone(),
                    ) {
                        Ok(cap) => Ok(Box::new(cap)),
                        Err(err) => {
                            warn!(
                                "Native WGC primary monitor capture unavailable ({err:#}); falling back to xcap"
                            );
                            Ok(Box::new(XcapMonitorCapturer::try_new(
                                preset,
                                target_rect.clone(),
                            )?))
                        }
                    }
                }
                CaptureTarget::Window { id, label } => {
                    Ok(Box::new(windows_wgc::WindowsWgcWindowCapturer::try_new(
                        preset,
                        *id,
                        label,
                        target_rect.clone(),
                    )?))
                }
            }
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (&audio_tx, &audio_enabled);
            match tgt {
                CaptureTarget::PrimaryDisplay => Ok(Box::new(XcapMonitorCapturer::try_new(
                    preset,
                    target_rect.clone(),
                )?)),
                CaptureTarget::Window { id, label } => Ok(Box::new(
                    LinuxXcapWindowCapturer::try_new(preset, *id, label, target_rect.clone())?,
                )),
            }
        }
    };

    match try_target(target) {
        Ok(cap) => cap,
        Err(err) => {
            if !matches!(target, CaptureTarget::PrimaryDisplay) {
                warn!("Window capture unavailable ({err:#}); falling back to primary screen");
                if let Ok(cap) = try_target(&CaptureTarget::PrimaryDisplay) {
                    return cap;
                }
            }
            let (w, h) = preset.dimensions();
            if let Ok(mut g) = target_rect.lock() {
                *g = None;
            }
            warn!("Native capture unavailable ({err:#}); falling back to synthetic test stream");
            Box::new(SyntheticTestCapturer::new(w, h))
        }
    }
}

/// Computes even target `(dst_w, dst_h)` fitting inside `(max_w, max_h)` while preserving aspect ratio.
pub(crate) fn compute_scaled_even_dimensions(
    src_w: u32,
    src_h: u32,
    max_w: u32,
    max_h: u32,
) -> (usize, usize) {
    let sw = src_w.max(2) as f64;
    let sh = src_h.max(2) as f64;
    let scale = (max_w.max(2) as f64 / sw)
        .min(max_h.max(2) as f64 / sh)
        .min(1.0);
    let dw = (((sw * scale).round() as usize).max(2)) & !1;
    let dh = (((sh * scale).round() as usize).max(2)) & !1;
    (dw, dh)
}

/// Fast single-pass strided RGBA/BGRA -> BT.709 Planar YUV420P converter.
#[allow(clippy::too_many_arguments)]
fn packed32_strided_to_scaled_yuv420p<const BGRA: bool>(
    frame_id: u64,
    capture_timestamp_us: u64,
    src_width: u32,
    src_height: u32,
    row_stride: usize,
    pixels: &[u8],
    max_width: u32,
    max_height: u32,
) -> Yuv420pFrame {
    let (dst_w, dst_h) =
        compute_scaled_even_dimensions(src_width, src_height, max_width, max_height);
    let uv_w = dst_w / 2;
    let uv_h = dst_h / 2;

    let mut y_plane = vec![16u8; dst_w * dst_h];
    let mut u_plane = vec![128u8; uv_w * uv_h];
    let mut v_plane = vec![128u8; uv_w * uv_h];

    let src_w = src_width as usize;
    let src_h = src_height as usize;
    let min_row = src_w.saturating_mul(4);
    let needed_len = src_h
        .saturating_sub(1)
        .saturating_mul(row_stride)
        .saturating_add(min_row);
    if src_w < 2 || src_h < 2 || row_stride < min_row || pixels.len() < needed_len {
        return Yuv420pFrame {
            frame_id,
            capture_timestamp_us,
            width: dst_w as u32,
            height: dst_h as u32,
            y_plane,
            u_plane,
            v_plane,
        };
    }

    #[inline(always)]
    fn bt709_y(r: i32, g: i32, b: i32) -> u8 {
        (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16).clamp(16, 235) as u8
    }

    #[inline(always)]
    fn unpack_rgb<const IS_BGRA: bool>(p: &[u8]) -> (i32, i32, i32) {
        if IS_BGRA {
            (i32::from(p[2]), i32::from(p[1]), i32::from(p[0]))
        } else {
            (i32::from(p[0]), i32::from(p[1]), i32::from(p[2]))
        }
    }

    let x_lut: Vec<usize> = (0..dst_w)
        .map(|dx| ((dx * src_w) / dst_w).min(src_w - 1) * 4)
        .collect();

    for y2 in 0..uv_h {
        let sy0 = (((y2 * 2) * src_h) / dst_h).min(src_h - 1) * row_stride;
        let sy1 = (((y2 * 2 + 1) * src_h) / dst_h).min(src_h - 1) * row_stride;
        let dy0 = (y2 * 2) * dst_w;
        let dy1 = (y2 * 2 + 1) * dst_w;
        let duv = y2 * uv_w;

        for x2 in 0..uv_w {
            let sx0 = x_lut[x2 * 2];
            let sx1 = x_lut[x2 * 2 + 1];

            let (r00, g00, b00) = unpack_rgb::<BGRA>(&pixels[sy0 + sx0..sy0 + sx0 + 3]);
            let (r01, g01, b01) = unpack_rgb::<BGRA>(&pixels[sy0 + sx1..sy0 + sx1 + 3]);
            let (r10, g10, b10) = unpack_rgb::<BGRA>(&pixels[sy1 + sx0..sy1 + sx0 + 3]);
            let (r11, g11, b11) = unpack_rgb::<BGRA>(&pixels[sy1 + sx1..sy1 + sx1 + 3]);

            y_plane[dy0 + x2 * 2] = bt709_y(r00, g00, b00);
            y_plane[dy0 + x2 * 2 + 1] = bt709_y(r01, g01, b01);
            y_plane[dy1 + x2 * 2] = bt709_y(r10, g10, b10);
            y_plane[dy1 + x2 * 2 + 1] = bt709_y(r11, g11, b11);

            let r_avg = (r00 + r01 + r10 + r11 + 2) >> 2;
            let g_avg = (g00 + g01 + g10 + g11 + 2) >> 2;
            let b_avg = (b00 + b01 + b10 + b11 + 2) >> 2;

            let u = (((-26 * r_avg - 86 * g_avg + 112 * b_avg + 128) >> 8) + 128).clamp(16, 240);
            let v = (((112 * r_avg - 102 * g_avg - 10 * b_avg + 128) >> 8) + 128).clamp(16, 240);
            u_plane[duv + x2] = u as u8;
            v_plane[duv + x2] = v as u8;
        }
    }

    Yuv420pFrame {
        frame_id,
        capture_timestamp_us,
        width: dst_w as u32,
        height: dst_h as u32,
        y_plane,
        u_plane,
        v_plane,
    }
}

pub fn rgba_to_scaled_yuv420p(
    frame_id: u64,
    capture_timestamp_us: u64,
    src_width: u32,
    src_height: u32,
    rgba: &[u8],
    max_width: u32,
    max_height: u32,
) -> Yuv420pFrame {
    let stride = (src_width as usize).saturating_mul(4);
    packed32_strided_to_scaled_yuv420p::<false>(
        frame_id,
        capture_timestamp_us,
        src_width,
        src_height,
        stride,
        rgba,
        max_width,
        max_height,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn bgra_strided_to_scaled_yuv420p(
    frame_id: u64,
    capture_timestamp_us: u64,
    src_width: u32,
    src_height: u32,
    row_stride: usize,
    bgra: &[u8],
    max_width: u32,
    max_height: u32,
) -> Yuv420pFrame {
    packed32_strided_to_scaled_yuv420p::<true>(
        frame_id,
        capture_timestamp_us,
        src_width,
        src_height,
        row_stride,
        bgra,
        max_width,
        max_height,
    )
}

/// Animated synthetic YUV420P test source used for unit tests and headless fallback.
pub struct SyntheticTestCapturer {
    width: u32,
    height: u32,
    frame_id: u64,
}

impl SyntheticTestCapturer {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width: width.max(16) & !1,
            height: height.max(16) & !1,
            frame_id: 0,
        }
    }
}

impl ScreenCapturer for SyntheticTestCapturer {
    fn next_frame(&mut self) -> anyhow::Result<Yuv420pFrame> {
        self.frame_id += 1;
        let now_us = now_micros();

        let w = self.width as usize;
        let h = self.height as usize;
        let uv_w = w / 2;
        let uv_h = h / 2;

        let mut y_plane = vec![24u8; w * h];
        let mut u_plane = vec![128u8; uv_w * uv_h];
        let mut v_plane = vec![128u8; uv_w * uv_h];

        let bar_x = ((self.frame_id as usize) * 8) % w;

        for y in 0..h {
            for x in 0..w {
                let dist = x.abs_diff(bar_x);
                let luma = if dist < 10 {
                    235
                } else {
                    30 + (((x * 140) / w.max(1) + (y * 50) / h.max(1)) as u8)
                };
                y_plane[y * w + x] = luma;
            }
        }

        for uy in 0..uv_h {
            for ux in 0..uv_w {
                let phase = (self.frame_id as usize * 2) % 255;
                u_plane[uy * uv_w + ux] = (90 + ((ux * 110) / uv_w.max(1) + phase / 4) % 120) as u8;
                v_plane[uy * uv_w + ux] = (85 + ((uy * 120) / uv_h.max(1)) % 130) as u8;
            }
        }

        Ok(Yuv420pFrame {
            frame_id: self.frame_id,
            capture_timestamp_us: now_us,
            width: self.width,
            height: self.height,
            y_plane,
            u_plane,
            v_plane,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_and_bgra_strided_to_scaled_yuv420p_match() {
        let src_w = 640u32;
        let src_h = 360u32;
        let mut rgba = Vec::with_capacity((src_w * src_h * 4) as usize);
        let stride = (src_w as usize * 4) + 64;
        let mut bgra_strided = vec![0u8; stride * src_h as usize];

        for y in 0..src_h as usize {
            for x in 0..src_w as usize {
                let r = ((x * 255) / src_w as usize) as u8;
                let g = ((y * 255) / src_h as usize) as u8;
                let b = 140u8;
                rgba.extend_from_slice(&[r, g, b, 255]);
                let off = y * stride + x * 4;
                bgra_strided[off..off + 4].copy_from_slice(&[b, g, r, 255]);
            }
        }

        let f_rgba = rgba_to_scaled_yuv420p(1, 1000, src_w, src_h, &rgba, 320, 180);
        let f_bgra =
            bgra_strided_to_scaled_yuv420p(1, 1000, src_w, src_h, stride, &bgra_strided, 320, 180);

        assert_eq!(f_rgba.width, 320);
        assert_eq!(f_rgba.height, 180);
        assert_eq!(f_rgba.y_plane, f_bgra.y_plane);
        assert_eq!(f_rgba.u_plane, f_bgra.u_plane);
        assert_eq!(f_rgba.v_plane, f_bgra.v_plane);
    }

    #[test]
    fn shareable_window_display_label_formats_cleanly() {
        let w = ShareableWindow {
            id: 1,
            app_name: "Steam".into(),
            title: "ELDEN RING".into(),
            width: 1920,
            height: 1080,
        };
        assert_eq!(w.display_label(), "Steam — ELDEN RING");
    }
}
