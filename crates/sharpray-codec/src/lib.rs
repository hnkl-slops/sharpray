//! Low-latency H.264 video encoder, decoder, packetizer, and zero-HOL-blocking reassembler
//! powered by `shiguredo_openh264` + automatic Cisco OpenH264 v2.6.0 dynamic library loader.

pub mod cisco_loader;

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use anyhow::Context;
use sharpray_capture::Yuv420pFrame;
use sharpray_protocol::{MAX_VIDEO_FRAGMENT_PAYLOAD, VideoCodec, VideoFragment};
use shiguredo_openh264::{
    ComplexityMode, DecodedFrame, Decoder, EncodeOptions, Encoder, EncoderConfig, FrameType,
    RateControlMode, SliceMode,
};

pub use cisco_loader::load_or_download_openh264;

const ANNEX_B_START_CODE: [u8; 4] = [0x00, 0x00, 0x00, 0x01];

pub struct EncodedAccessUnit {
    pub is_keyframe: bool,
    pub annex_b: Vec<u8>,
}

/// Real-time zero-B-frame H.264 encoder using `shiguredo_openh264`.
pub struct H264StreamEncoder {
    encoder: Encoder,
    width: u32,
    height: u32,
    force_next_idr: bool,
}

impl H264StreamEncoder {
    pub fn new(
        width: u32,
        height: u32,
        target_fps: u16,
        bitrate_kbps: u32,
    ) -> anyhow::Result<Self> {
        let lib = load_or_download_openh264()?;
        let w = (width.max(16) & !1) as usize;
        let h = (height.max(16) & !1) as usize;
        let bps = (bitrate_kbps.max(500) as usize).saturating_mul(1000);
        let fps = usize::from(target_fps.max(1));

        let mut cfg = EncoderConfig::new(w, h, bps, fps, 1);
        cfg.complexity_mode = Some(ComplexityMode::Low);
        cfg.rate_control_mode = Some(RateControlMode::Bitrate);
        cfg.intra_period = Some(fps * 2);
        cfg.slice_mode = Some(SliceMode::Single);
        cfg.thread_count = NonZeroUsize::new(4);
        cfg.denoise = Some(false);
        cfg.long_term_reference = Some(false);

        let encoder = Encoder::new(lib, cfg).context("failed to initialize H.264 encoder")?;
        Ok(Self {
            encoder,
            width: w as u32,
            height: h as u32,
            force_next_idr: true,
        })
    }

    pub fn request_idr(&mut self) {
        self.force_next_idr = true;
    }

    pub fn encode(&mut self, frame: &Yuv420pFrame) -> anyhow::Result<Option<EncodedAccessUnit>> {
        if frame.width != self.width || frame.height != self.height {
            self.encoder
                .set_resolution(frame.width as usize, frame.height as usize)?;
            self.width = frame.width;
            self.height = frame.height;
            self.force_next_idr = true;
        }

        let opts = EncodeOptions {
            force_idr: self.force_next_idr,
        };
        self.force_next_idr = false;

        let Some(encoded) =
            self.encoder
                .encode(&frame.y_plane, &frame.u_plane, &frame.v_plane, &opts)?
        else {
            return Ok(None);
        };

        let is_keyframe = matches!(encoded.frame_type, FrameType::Idr | FrameType::I);

        // `shiguredo_openh264` separates SPS/PPS NAL bodies into `sps_list` / `pps_list` without start codes.
        // Re-prepend Annex-B `00 00 00 01` + SPS + PPS so every IDR frame is self-contained for newly joined clients.
        let extra_hdr_bytes: usize = encoded
            .sps_list
            .iter()
            .chain(encoded.pps_list.iter())
            .map(|nal| 4 + nal.len())
            .sum();

        let mut annex_b = Vec::with_capacity(extra_hdr_bytes + encoded.data.len());
        for sps in &encoded.sps_list {
            annex_b.extend_from_slice(&ANNEX_B_START_CODE);
            annex_b.extend_from_slice(sps);
        }
        for pps in &encoded.pps_list {
            annex_b.extend_from_slice(&ANNEX_B_START_CODE);
            annex_b.extend_from_slice(pps);
        }
        annex_b.extend_from_slice(&encoded.data);

        Ok(Some(EncodedAccessUnit {
            is_keyframe,
            annex_b,
        }))
    }
}

/// Real-time zero-delay H.264 decoder using `shiguredo_openh264`.
pub struct H264StreamDecoder {
    decoder: Decoder,
}

impl H264StreamDecoder {
    pub fn new() -> anyhow::Result<Self> {
        let lib = load_or_download_openh264()?;
        let decoder = Decoder::new(lib).context("failed to initialize H.264 decoder")?;
        Ok(Self { decoder })
    }

    pub fn decode(
        &mut self,
        frame_id: u64,
        capture_timestamp_us: u64,
        annex_b: &[u8],
    ) -> anyhow::Result<Option<Yuv420pFrame>> {
        let Some(decoded) = self.decoder.decode(annex_b)? else {
            return Ok(None);
        };
        Ok(Some(decoded_to_yuv420p(
            frame_id,
            capture_timestamp_us,
            &decoded,
        )))
    }
}

fn decoded_to_yuv420p(frame_id: u64, capture_timestamp_us: u64, d: &DecodedFrame) -> Yuv420pFrame {
    let w = d.width() & !1;
    let h = d.height() & !1;
    let uv_w = w / 2;
    let uv_h = h / 2;

    let pack_plane = |src: &[u8], stride: usize, row_w: usize, rows: usize| -> Vec<u8> {
        if stride == row_w && src.len() >= row_w * rows {
            src[..row_w * rows].to_vec()
        } else {
            let mut out = vec![0u8; row_w * rows];
            for r in 0..rows {
                let s0 = r * stride;
                let s1 = s0 + row_w;
                if s1 <= src.len() {
                    out[r * row_w..(r + 1) * row_w].copy_from_slice(&src[s0..s1]);
                }
            }
            out
        }
    };

    Yuv420pFrame {
        frame_id,
        capture_timestamp_us,
        width: w as u32,
        height: h as u32,
        y_plane: pack_plane(d.y_plane(), d.y_stride(), w, h),
        u_plane: pack_plane(d.u_plane(), d.u_stride(), uv_w, uv_h),
        v_plane: pack_plane(d.v_plane(), d.v_stride(), uv_w, uv_h),
    }
}

/// Splits an encoded video access unit (or raw test frame) into MTU-safe QUIC datagram fragments.
#[allow(clippy::too_many_arguments)]
pub fn packetize_frame(
    frame_id: u64,
    capture_timestamp_us: u64,
    encode_duration_us: u16,
    width: u16,
    height: u16,
    is_keyframe: bool,
    codec: VideoCodec,
    encoded_bytes: &[u8],
) -> Vec<VideoFragment> {
    let chunks: Vec<&[u8]> = if encoded_bytes.is_empty() {
        vec![&[]]
    } else {
        encoded_bytes.chunks(MAX_VIDEO_FRAGMENT_PAYLOAD).collect()
    };
    let fragment_count = u16::try_from(chunks.len()).unwrap_or(u16::MAX);

    chunks
        .into_iter()
        .enumerate()
        .map(|(idx, slice)| VideoFragment {
            frame_id,
            capture_timestamp_us,
            encode_duration_us,
            width,
            height,
            fragment_index: idx as u16,
            fragment_count,
            is_keyframe,
            codec,
            payload: slice.to_vec(),
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct ReassembledVideoFrame {
    pub frame_id: u64,
    pub capture_timestamp_us: u64,
    pub encode_duration_us: u16,
    pub width: u16,
    pub height: u16,
    pub is_keyframe: bool,
    pub codec: VideoCodec,
    pub data: Vec<u8>,
}

impl ReassembledVideoFrame {
    pub fn decode_if_raw_test(&self) -> Option<Yuv420pFrame> {
        if self.codec != VideoCodec::RawYuv420pTest {
            return None;
        }
        Yuv420pFrame::from_contiguous_bytes(
            self.frame_id,
            self.capture_timestamp_us,
            u32::from(self.width),
            u32::from(self.height),
            &self.data,
        )
    }
}

struct PendingFrame {
    capture_timestamp_us: u64,
    encode_duration_us: u16,
    width: u16,
    height: u16,
    fragment_count: u16,
    is_keyframe: bool,
    codec: VideoCodec,
    fragments: Vec<Option<Vec<u8>>>,
    received: u16,
}

/// Bounded zero-HOL-blocking video fragment reassembler.
/// Signals when a frame drop occurred so the client can immediately request a fresh H.264 IDR keyframe.
pub struct VideoReassembler {
    max_inflight_frames: usize,
    latest_completed_frame: u64,
    inflight: BTreeMap<u64, PendingFrame>,
    dropped_frames: u64,
}

impl VideoReassembler {
    pub fn new(max_inflight_frames: usize) -> Self {
        Self {
            max_inflight_frames: max_inflight_frames.max(2),
            latest_completed_frame: 0,
            inflight: BTreeMap::new(),
            dropped_frames: 0,
        }
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }

    pub fn latest_completed_frame(&self) -> u64 {
        self.latest_completed_frame
    }

    pub fn push_fragment(&mut self, frag: VideoFragment) -> (Option<ReassembledVideoFrame>, bool) {
        if frag.frame_id <= self.latest_completed_frame || frag.fragment_count == 0 {
            return (None, false);
        }
        if frag.fragment_index >= frag.fragment_count {
            return (None, false);
        }

        let mut gap_detected = false;

        let entry = self
            .inflight
            .entry(frag.frame_id)
            .or_insert_with(|| PendingFrame {
                capture_timestamp_us: frag.capture_timestamp_us,
                encode_duration_us: frag.encode_duration_us,
                width: frag.width,
                height: frag.height,
                fragment_count: frag.fragment_count,
                is_keyframe: frag.is_keyframe,
                codec: frag.codec,
                fragments: vec![None; usize::from(frag.fragment_count)],
                received: 0,
            });

        if entry.fragment_count != frag.fragment_count {
            return (None, false);
        }

        let slot = &mut entry.fragments[usize::from(frag.fragment_index)];
        if slot.is_none() {
            *slot = Some(frag.payload);
            entry.received += 1;
        }

        if entry.received == entry.fragment_count {
            let Some(completed) = self.inflight.remove(&frag.frame_id) else {
                return (None, false);
            };
            if self.latest_completed_frame > 0
                && frag.frame_id > self.latest_completed_frame + 1
                && !completed.is_keyframe
            {
                gap_detected = true;
            }

            let stale_ids: Vec<u64> = self
                .inflight
                .range(..frag.frame_id)
                .map(|(&id, _)| id)
                .collect();
            for stale in stale_ids {
                self.inflight.remove(&stale);
                self.dropped_frames += 1;
                gap_detected = true;
            }
            self.latest_completed_frame = frag.frame_id;

            let total_bytes: usize = completed
                .fragments
                .iter()
                .filter_map(|f| f.as_ref().map(Vec::len))
                .sum();
            let mut data = Vec::with_capacity(total_bytes);
            for part in completed.fragments.into_iter().flatten() {
                data.extend_from_slice(&part);
            }

            return (
                Some(ReassembledVideoFrame {
                    frame_id: frag.frame_id,
                    capture_timestamp_us: completed.capture_timestamp_us,
                    encode_duration_us: completed.encode_duration_us,
                    width: completed.width,
                    height: completed.height,
                    is_keyframe: completed.is_keyframe,
                    codec: completed.codec,
                    data,
                }),
                gap_detected,
            );
        }

        while self.inflight.len() > self.max_inflight_frames {
            if let Some((&oldest_id, _)) = self.inflight.first_key_value() {
                self.inflight.remove(&oldest_id);
                self.dropped_frames += 1;
                gap_detected = true;
            }
        }

        (None, gap_detected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sharpray_capture::{ScreenCapturer, SyntheticTestCapturer};

    #[test]
    fn packetize_and_reassemble_out_of_order() {
        let mut cap = SyntheticTestCapturer::new(160, 90);
        let frame = cap.next_frame().expect("synthetic frame");
        let raw = frame.to_contiguous_bytes();

        let mut fragments = packetize_frame(
            frame.frame_id,
            frame.capture_timestamp_us,
            120,
            frame.width as u16,
            frame.height as u16,
            true,
            VideoCodec::RawYuv420pTest,
            &raw,
        );
        assert!(fragments.len() > 1);
        fragments.reverse();

        let mut reassembler = VideoReassembler::new(4);
        let mut output = None;
        for frag in fragments {
            let (done, _) = reassembler.push_fragment(frag);
            if done.is_some() {
                output = done;
            }
        }

        let done = output.expect("frame reassembled");
        assert_eq!(done.data, raw);
        let decoded = done.decode_if_raw_test().expect("decode yuv");
        assert_eq!(decoded.y_plane, frame.y_plane);
    }

    #[test]
    fn h264_encode_and_decode_roundtrip_if_library_available() {
        if load_or_download_openh264().is_err() {
            // Skip gracefully in offline sandboxes where Cisco's binary hasn't been cached yet.
            return;
        }
        let mut cap = SyntheticTestCapturer::new(320, 180);
        let mut enc = H264StreamEncoder::new(320, 180, 60, 4_000).expect("h264 encoder");
        let mut dec = H264StreamDecoder::new().expect("h264 decoder");

        let src = cap.next_frame().unwrap();
        let au = enc.encode(&src).unwrap().expect("encoded IDR frame");
        assert!(au.is_keyframe);
        assert!(!au.annex_b.is_empty());

        let out = dec
            .decode(src.frame_id, src.capture_timestamp_us, &au.annex_b)
            .unwrap()
            .expect("decoded frame");
        assert_eq!(out.width, 320);
        assert_eq!(out.height, 180);
        assert_eq!(out.y_plane.len(), 320 * 180);
    }
}
