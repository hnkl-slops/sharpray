//! Cross-platform OS screen capture powered by `xcap`
//! (macOS `ScreenCaptureKit`, Windows `DXGI Desktop Duplication`, Linux `PipeWire` / `XCB`)
//! with fused scaling + RGBA -> Planar YUV420P conversion and synthetic test fallback.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tracing::{info, warn};
use xcap::{FrameBufferPool, FrameReceiver, Monitor, VideoRecorder};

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

/// Real OS screen capturer powered by `xcap::VideoRecorder`.
pub struct NativeScreenCapturer {
    recorder: VideoRecorder,
    receiver: FrameReceiver,
    pool: FrameBufferPool,
    max_width: u32,
    max_height: u32,
    frame_id: u64,
    last_frame: Option<Yuv420pFrame>,
}

// SAFETY: `NativeScreenCapturer` owns its `VideoRecorder` and `FrameReceiver`, and is accessed
// exclusively from the single dedicated capture-encode thread via `&mut self`.
unsafe impl Send for NativeScreenCapturer {}

impl NativeScreenCapturer {
    pub fn try_new(preset: CapturePreset) -> anyhow::Result<Self> {
        let monitors = Monitor::all()?;
        let monitor = monitors
            .iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .or_else(|| monitors.first())
            .ok_or_else(|| anyhow::anyhow!("no display monitor found"))?;

        let pool = FrameBufferPool::new(3);
        let (max_width, max_height) = preset.dimensions();

        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let (recorder, receiver) = {
            use xcap::{OutputSize, VideoRecorderOptions};
            let opts = VideoRecorderOptions {
                fps: u32::from(preset.fps()),
                captures_cursor: true,
                excludes_own_windows: false,
                output_size: OutputSize::Logical,
                channel_capacity: Some(1),
                buffer_pool: Some(pool.clone()),
                ..VideoRecorderOptions::default()
            };
            monitor.video_recorder_with_options(opts)?
        };

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let (recorder, receiver) = monitor.video_recorder()?;

        recorder.start()?;
        info!("Started native OS screen capturer ({preset:?})");

        Ok(Self {
            recorder,
            receiver,
            pool,
            max_width,
            max_height,
            frame_id: 0,
            last_frame: None,
        })
    }
}

impl Drop for NativeScreenCapturer {
    fn drop(&mut self) {
        let _ = self.recorder.stop();
    }
}

impl ScreenCapturer for NativeScreenCapturer {
    fn next_frame(&mut self) -> anyhow::Result<Yuv420pFrame> {
        // Wait briefly for a fresh frame from the compositor; if the desktop is completely static
        // (ScreenCaptureKit / DXGI suppress duplicate static frames), re-emit the latest frame so
        // late-joining clients or packet-loss recovery still receive steady frames.
        match self.receiver.recv_timeout(Duration::from_millis(32)) {
            Ok(raw_frame) => {
                self.frame_id += 1;
                let ts = now_micros();
                let yuv = rgba_to_scaled_yuv420p(
                    self.frame_id,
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
                    self.frame_id += 1;
                    cached.frame_id = self.frame_id;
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

/// Opens the native OS screen capturer, falling back gracefully to `SyntheticTestCapturer`
/// if screen capture permissions or a display server are unavailable (e.g. headless CI).
pub fn open_best_capturer(preset: CapturePreset) -> Box<dyn ScreenCapturer> {
    match NativeScreenCapturer::try_new(preset) {
        Ok(native) => Box::new(native),
        Err(err) => {
            let (w, h) = preset.dimensions();
            warn!(
                "Native screen capture unavailable ({err:#}); falling back to synthetic test stream"
            );
            Box::new(SyntheticTestCapturer::new(w, h))
        }
    }
}

/// Computes even target `(dst_w, dst_h)` fitting inside `(max_w, max_h)` while preserving aspect ratio.
fn compute_scaled_even_dimensions(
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

/// Fast single-pass nearest/box-sampled RGBA -> BT.709 Planar YUV420P converter.
/// Converts only the target output pixels (`dst_w * dst_h`), avoiding full-4K intermediate buffers.
pub fn rgba_to_scaled_yuv420p(
    frame_id: u64,
    capture_timestamp_us: u64,
    src_width: u32,
    src_height: u32,
    rgba: &[u8],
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
    let row_bytes = src_w.saturating_mul(4);
    if src_w < 2 || src_h < 2 || rgba.len() < src_h.saturating_mul(row_bytes) {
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

    // Precompute source X column offsets to avoid per-pixel division in the inner loop.
    let x_lut: Vec<usize> = (0..dst_w)
        .map(|dx| ((dx * src_w) / dst_w).min(src_w - 1) * 4)
        .collect();

    for y2 in 0..uv_h {
        let sy0 = (((y2 * 2) * src_h) / dst_h).min(src_h - 1) * row_bytes;
        let sy1 = (((y2 * 2 + 1) * src_h) / dst_h).min(src_h - 1) * row_bytes;
        let dy0 = (y2 * 2) * dst_w;
        let dy1 = (y2 * 2 + 1) * dst_w;
        let duv = y2 * uv_w;

        for x2 in 0..uv_w {
            let sx0 = x_lut[x2 * 2];
            let sx1 = x_lut[x2 * 2 + 1];

            let p00 = &rgba[sy0 + sx0..sy0 + sx0 + 3];
            let p01 = &rgba[sy0 + sx1..sy0 + sx1 + 3];
            let p10 = &rgba[sy1 + sx0..sy1 + sx0 + 3];
            let p11 = &rgba[sy1 + sx1..sy1 + sx1 + 3];

            let (r00, g00, b00) = (i32::from(p00[0]), i32::from(p00[1]), i32::from(p00[2]));
            let (r01, g01, b01) = (i32::from(p01[0]), i32::from(p01[1]), i32::from(p01[2]));
            let (r10, g10, b10) = (i32::from(p10[0]), i32::from(p10[1]), i32::from(p10[2]));
            let (r11, g11, b11) = (i32::from(p11[0]), i32::from(p11[1]), i32::from(p11[2]));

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
    fn rgba_to_scaled_yuv420p_downscales_and_packs_planes() {
        let src_w = 2560u32;
        let src_h = 1440u32;
        let rgba = vec![180u8; (src_w * src_h * 4) as usize];
        let yuv = rgba_to_scaled_yuv420p(1, 1000, src_w, src_h, &rgba, 1280, 720);
        assert_eq!(yuv.width, 1280);
        assert_eq!(yuv.height, 720);
        assert_eq!(yuv.y_plane.len(), 1280 * 720);
        assert_eq!(yuv.u_plane.len(), 640 * 360);
        assert_eq!(yuv.v_plane.len(), 640 * 360);
    }
}
