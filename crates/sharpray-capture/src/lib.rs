//! Cross-platform OS screen capture (`scap`: ScreenCaptureKit / Windows.Graphics.Capture / PipeWire)
//! with fast NV12 & BGRA/RGBx -> Planar YUV420P conversion and automatic synthetic test fallback.

use std::time::{SystemTime, UNIX_EPOCH};

use scap::capturer::{Capturer, Options, Resolution};
use scap::frame::{Frame, FrameType, VideoFrame, YUVFrame};
use tracing::{info, warn};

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
    fn backend_label(&self) -> &'static str;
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

    fn to_scap_resolution(self) -> Resolution {
        match self {
            Self::Hd720p60 => Resolution::_720p,
            Self::Fhd1080p60 => Resolution::_1080p,
        }
    }
}

/// Real OS screen capturer powered by `scap` (ScreenCaptureKit / WGC / PipeWire).
pub struct NativeScreenCapturer {
    capturer: Capturer,
    frame_id: u64,
}

// SAFETY: `Capturer` owns its internal engine handle and mpsc receiver, and is accessed exclusively
// from a dedicated capture blocking thread via `&mut self`.
unsafe impl Send for NativeScreenCapturer {}

impl NativeScreenCapturer {
    pub fn try_new(preset: CapturePreset) -> anyhow::Result<Self> {
        if !scap::is_supported() {
            anyhow::bail!("OS screen capture is not supported on this platform");
        }
        if !scap::has_permission() && !scap::request_permission() {
            anyhow::bail!("screen recording permission not granted");
        }

        // On macOS ScreenCaptureKit, `YUVFrame` outputs hardware NV12 directly without CPU RGB conversion.
        // On Windows/Linux, `BGRAFrame` is universally supported by WGC and PipeWire.
        let output_type = if cfg!(target_os = "macos") {
            FrameType::YUVFrame
        } else {
            FrameType::BGRAFrame
        };

        let options = Options {
            fps: u32::from(preset.fps()),
            show_cursor: true,
            show_highlight: false,
            output_type,
            output_resolution: preset.to_scap_resolution(),
            captures_audio: false,
            ..Default::default()
        };

        let mut capturer = Capturer::build(options)?;
        capturer.start_capture();
        info!("Started native OS screen capturer ({preset:?})");

        Ok(Self {
            capturer,
            frame_id: 0,
        })
    }
}

impl Drop for NativeScreenCapturer {
    fn drop(&mut self) {
        self.capturer.stop_capture();
    }
}

impl ScreenCapturer for NativeScreenCapturer {
    fn backend_label(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            "ScreenCaptureKit"
        } else if cfg!(target_os = "windows") {
            "Windows.Graphics.Capture"
        } else {
            "PipeWire"
        }
    }

    fn next_frame(&mut self) -> anyhow::Result<Yuv420pFrame> {
        let video = loop {
            match self.capturer.get_next_frame()? {
                Frame::Video(v) => break v,
                Frame::Audio(_) => continue,
            }
        };

        self.frame_id += 1;
        let ts = now_micros();

        match video {
            VideoFrame::YUVFrame(nv12) => Ok(nv12_to_yuv420p(self.frame_id, ts, &nv12)),
            VideoFrame::BGRA(f) => Ok(bgra_like_to_yuv420p(
                self.frame_id,
                ts,
                f.width as u32,
                f.height as u32,
                &f.data,
                4,
                true,
            )),
            VideoFrame::BGRx(f) => Ok(bgra_like_to_yuv420p(
                self.frame_id,
                ts,
                f.width as u32,
                f.height as u32,
                &f.data,
                4,
                true,
            )),
            VideoFrame::BGR0(f) => Ok(bgra_like_to_yuv420p(
                self.frame_id,
                ts,
                f.width as u32,
                f.height as u32,
                &f.data,
                3,
                true,
            )),
            VideoFrame::RGBx(f) => Ok(bgra_like_to_yuv420p(
                self.frame_id,
                ts,
                f.width as u32,
                f.height as u32,
                &f.data,
                4,
                false,
            )),
            VideoFrame::RGB(f) => Ok(bgra_like_to_yuv420p(
                self.frame_id,
                ts,
                f.width as u32,
                f.height as u32,
                &f.data,
                3,
                false,
            )),
            VideoFrame::XBGR(f) => Ok(xbgr_to_yuv420p(
                self.frame_id,
                ts,
                f.width as u32,
                f.height as u32,
                &f.data,
            )),
        }
    }
}

/// Opens the native OS screen capturer, falling back gracefully to `SyntheticTestCapturer`
/// if screen capture permissions are unavailable (e.g. headless CI).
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

/// Unpacks a strided NV12 (`Y` plane + interleaved `UV` plane) frame into planar I420 (`Y`, `U`, `V`).
pub fn nv12_to_yuv420p(frame_id: u64, capture_timestamp_us: u64, nv12: &YUVFrame) -> Yuv420pFrame {
    let w = (nv12.width.max(2) as usize) & !1;
    let h = (nv12.height.max(2) as usize) & !1;
    let y_stride = nv12.luminance_stride.max(w as i32) as usize;
    let uv_stride = nv12.chrominance_stride.max(w as i32) as usize;
    let uv_w = w / 2;
    let uv_h = h / 2;

    let mut y_plane = vec![16u8; w * h];
    let mut u_plane = vec![128u8; uv_w * uv_h];
    let mut v_plane = vec![128u8; uv_w * uv_h];

    for row in 0..h {
        let src_start = row * y_stride;
        let src_end = src_start + w;
        if src_end <= nv12.luminance_bytes.len() {
            y_plane[row * w..(row + 1) * w]
                .copy_from_slice(&nv12.luminance_bytes[src_start..src_end]);
        }
    }

    for row in 0..uv_h {
        let src_start = row * uv_stride;
        let src_end = src_start + uv_w * 2;
        if src_end <= nv12.chrominance_bytes.len() {
            let uv_row = &nv12.chrominance_bytes[src_start..src_end];
            let dst_base = row * uv_w;
            for col in 0..uv_w {
                u_plane[dst_base + col] = uv_row[col * 2];
                v_plane[dst_base + col] = uv_row[col * 2 + 1];
            }
        }
    }

    Yuv420pFrame {
        frame_id,
        capture_timestamp_us,
        width: w as u32,
        height: h as u32,
        y_plane,
        u_plane,
        v_plane,
    }
}

/// Fast fixed-point BT.709 BGRA/BGR/RGBA/RGB -> Planar YUV420P converter (2x2 chroma subsampling).
pub fn bgra_like_to_yuv420p(
    frame_id: u64,
    capture_timestamp_us: u64,
    raw_width: u32,
    raw_height: u32,
    data: &[u8],
    bpp: usize,
    bgr_order: bool,
) -> Yuv420pFrame {
    let w = (raw_width.max(2) as usize) & !1;
    let h = (raw_height.max(2) as usize) & !1;
    let row_bytes = (raw_width as usize) * bpp;
    let uv_w = w / 2;
    let uv_h = h / 2;

    let mut y_plane = vec![16u8; w * h];
    let mut u_plane = vec![128u8; uv_w * uv_h];
    let mut v_plane = vec![128u8; uv_w * uv_h];

    if data.len() < h * row_bytes {
        return Yuv420pFrame {
            frame_id,
            capture_timestamp_us,
            width: w as u32,
            height: h as u32,
            y_plane,
            u_plane,
            v_plane,
        };
    }

    #[inline(always)]
    fn rgb_at(px: &[u8], bgr: bool) -> (i32, i32, i32) {
        if bgr {
            (i32::from(px[2]), i32::from(px[1]), i32::from(px[0]))
        } else {
            (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]))
        }
    }

    #[inline(always)]
    fn bt709_y(r: i32, g: i32, b: i32) -> u8 {
        (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16).clamp(16, 235) as u8
    }

    for y2 in 0..uv_h {
        let r0 = (y2 * 2) * row_bytes;
        let r1 = (y2 * 2 + 1) * row_bytes;
        let y_out0 = (y2 * 2) * w;
        let y_out1 = (y2 * 2 + 1) * w;
        let uv_out = y2 * uv_w;

        for x2 in 0..uv_w {
            let c0 = (x2 * 2) * bpp;
            let c1 = (x2 * 2 + 1) * bpp;

            let (r00, g00, b00) = rgb_at(&data[r0 + c0..], bgr_order);
            let (r01, g01, b01) = rgb_at(&data[r0 + c1..], bgr_order);
            let (r10, g10, b10) = rgb_at(&data[r1 + c0..], bgr_order);
            let (r11, g11, b11) = rgb_at(&data[r1 + c1..], bgr_order);

            y_plane[y_out0 + x2 * 2] = bt709_y(r00, g00, b00);
            y_plane[y_out0 + x2 * 2 + 1] = bt709_y(r01, g01, b01);
            y_plane[y_out1 + x2 * 2] = bt709_y(r10, g10, b10);
            y_plane[y_out1 + x2 * 2 + 1] = bt709_y(r11, g11, b11);

            let r_avg = (r00 + r01 + r10 + r11 + 2) >> 2;
            let g_avg = (g00 + g01 + g10 + g11 + 2) >> 2;
            let b_avg = (b00 + b01 + b10 + b11 + 2) >> 2;

            let u = (((-26 * r_avg - 86 * g_avg + 112 * b_avg + 128) >> 8) + 128).clamp(16, 240);
            let v = (((112 * r_avg - 102 * g_avg - 10 * b_avg + 128) >> 8) + 128).clamp(16, 240);
            u_plane[uv_out + x2] = u as u8;
            v_plane[uv_out + x2] = v as u8;
        }
    }

    Yuv420pFrame {
        frame_id,
        capture_timestamp_us,
        width: w as u32,
        height: h as u32,
        y_plane,
        u_plane,
        v_plane,
    }
}

fn xbgr_to_yuv420p(
    frame_id: u64,
    capture_timestamp_us: u64,
    raw_width: u32,
    raw_height: u32,
    data: &[u8],
) -> Yuv420pFrame {
    // XBGR stores [X, B, G, R] per pixel; shifting slice by 1 byte treats each pixel as [B, G, R, _].
    if data.len() > 1 {
        bgra_like_to_yuv420p(
            frame_id,
            capture_timestamp_us,
            raw_width,
            raw_height,
            &data[1..],
            4,
            true,
        )
    } else {
        bgra_like_to_yuv420p(
            frame_id,
            capture_timestamp_us,
            raw_width,
            raw_height,
            data,
            4,
            true,
        )
    }
}

/// Animated synthetic YUV420P test source used for unit tests and fallback when screen permissions are denied.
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
    fn backend_label(&self) -> &'static str {
        "SyntheticTest"
    }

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
    fn bgra_to_yuv420p_dimensions_and_planes() {
        let width = 64u32;
        let height = 36u32;
        let bgra = vec![180u8; (width * height * 4) as usize];
        let yuv = bgra_like_to_yuv420p(1, 1000, width, height, &bgra, 4, true);
        assert_eq!(yuv.width, width);
        assert_eq!(yuv.height, height);
        assert_eq!(yuv.y_plane.len(), (width * height) as usize);
        assert_eq!(yuv.u_plane.len(), ((width / 2) * (height / 2)) as usize);
        assert_eq!(yuv.v_plane.len(), ((width / 2) * (height / 2)) as usize);
    }
}
