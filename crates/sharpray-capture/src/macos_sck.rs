//! macOS `ScreenCaptureKit` 60fps Display / Desktop-Independent Window video + game audio capturer.

use std::ffi::c_void;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_media::{CMFormatDescription, CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetDataSize,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_32BGRA as PIXEL_FORMAT_32BGRA,
};
use objc2_foundation::{NSArray, NSError, NSObject};
use objc2_screen_capture_kit::{
    SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamOutput,
    SCStreamOutputType, SCWindow,
};
use sharpray_protocol::{AUDIO_CHANNELS, AUDIO_CHUNK_FRAMES, AUDIO_SAMPLE_RATE};
use tracing::{info, warn};

use crate::{
    AudioChunkSender, CapturePreset, CaptureTarget, ScreenCapturer, SharedTargetRect,
    TargetScreenRect, Yuv420pFrame, bgra_strided_to_scaled_yuv420p, compute_scaled_even_dimensions,
    now_micros,
};

const START_TIMEOUT: Duration = Duration::from_secs(5);
const AUDIO_FLAG_FLOAT: u32 = 1 << 0;
const AUDIO_FLAG_SIGNED_INT: u32 = 1 << 2;
const AUDIO_FLAG_NON_INTERLEAVED: u32 = 1 << 5;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct RawAudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

unsafe extern "C-unwind" {
    fn CMAudioFormatDescriptionGetStreamBasicDescription(
        desc: &CMFormatDescription,
    ) -> *const RawAudioStreamBasicDescription;
    fn CMSampleBufferGetNumSamples(sbuf: &CMSampleBuffer) -> isize;
}

fn fetch_shareable_content() -> anyhow::Result<Retained<SCShareableContent>> {
    let (tx, rx) = sync_channel::<Result<Retained<SCShareableContent>, String>>(1);
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let res = if !error.is_null() {
                Err(unsafe { (*error).localizedDescription().to_string() })
            } else if content.is_null() {
                Err("ScreenCaptureKit returned empty content".into())
            } else {
                Ok(unsafe { Retained::retain(content) }.expect("non-null shareable content"))
            };
            let _ = tx.send(res);
        },
    );
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true,
            false,
            &handler,
        );
    }

    match rx.recv_timeout(START_TIMEOUT) {
        Ok(Ok(c)) => Ok(c),
        Ok(Err(msg)) => anyhow::bail!("{msg}"),
        Err(_) => anyhow::bail!("timed out querying ScreenCaptureKit content"),
    }
}

struct SharpraySckOutputVars {
    running: Arc<AtomicBool>,
    max_width: u32,
    max_height: u32,
    video_tx: SyncSender<Yuv420pFrame>,
    audio_tx: Option<AudioChunkSender>,
    audio_enabled: Arc<AtomicBool>,
    audio_accum: Mutex<Vec<i16>>,
    raw_audio_scratch: Mutex<Vec<u8>>,
}

impl SharpraySckOutputVars {
    unsafe fn handle_video(&self, sample_buffer: &CMSampleBuffer) {
        if !self.running.load(Ordering::Acquire) {
            return;
        }
        unsafe {
            let Some(pixel_buffer) = CMSampleBuffer::image_buffer(sample_buffer) else {
                return;
            };
            if CVPixelBufferLockBaseAddress(&pixel_buffer, CVPixelBufferLockFlags::ReadOnly) != 0 {
                return;
            }
            let format = CVPixelBufferGetPixelFormatType(&pixel_buffer);
            let width = CVPixelBufferGetWidth(&pixel_buffer);
            let height = CVPixelBufferGetHeight(&pixel_buffer);
            if format == PIXEL_FORMAT_32BGRA && width >= 2 && height >= 2 {
                let stride = CVPixelBufferGetBytesPerRow(&pixel_buffer);
                let size = CVPixelBufferGetDataSize(&pixel_buffer);
                let base = CVPixelBufferGetBaseAddress(&pixel_buffer);
                let row_len = width.saturating_mul(4);
                let min_size = (height - 1).saturating_mul(stride).saturating_add(row_len);
                if !base.is_null() && stride >= row_len && size >= min_size {
                    let bgra = slice::from_raw_parts(base.cast::<u8>(), size);
                    let yuv = bgra_strided_to_scaled_yuv420p(
                        0,
                        now_micros(),
                        width as u32,
                        height as u32,
                        stride,
                        bgra,
                        self.max_width,
                        self.max_height,
                    );
                    let _ = self.video_tx.try_send(yuv);
                }
            }
            CVPixelBufferUnlockBaseAddress(&pixel_buffer, CVPixelBufferLockFlags::ReadOnly);
        }
    }

    unsafe fn handle_audio(&self, sample_buffer: &CMSampleBuffer) {
        if !self.running.load(Ordering::Acquire) || !self.audio_enabled.load(Ordering::Relaxed) {
            return;
        }
        let Some(audio_tx) = &self.audio_tx else {
            return;
        };

        unsafe {
            let num_frames = CMSampleBufferGetNumSamples(sample_buffer);
            if num_frames <= 0 {
                return;
            }
            let num_frames = num_frames as usize;

            let Some(fmt_desc) = sample_buffer.format_description() else {
                return;
            };
            let asbd_ptr = CMAudioFormatDescriptionGetStreamBasicDescription(&fmt_desc);
            if asbd_ptr.is_null() {
                return;
            }
            let asbd = *asbd_ptr;
            let channels = (asbd.channels_per_frame as usize).max(1);
            let is_float = (asbd.format_flags & AUDIO_FLAG_FLOAT) != 0;
            let is_signed_int = (asbd.format_flags & AUDIO_FLAG_SIGNED_INT) != 0;
            let is_planar = (asbd.format_flags & AUDIO_FLAG_NON_INTERLEAVED) != 0;

            let Some(block) = sample_buffer.data_buffer() else {
                return;
            };
            let total_bytes = block.data_length();
            if total_bytes == 0 {
                return;
            }

            let Ok(mut scratch) = self.raw_audio_scratch.lock() else {
                return;
            };
            scratch.resize(total_bytes, 0);
            if block.copy_data_bytes(
                0,
                total_bytes,
                std::ptr::NonNull::new(scratch.as_mut_ptr().cast::<c_void>()).unwrap(),
            ) != 0
            {
                return;
            }

            let Ok(mut accum) = self.audio_accum.lock() else {
                return;
            };

            if is_float && asbd.bits_per_channel == 32 {
                let floats: Vec<f32> = scratch
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_le_bytes)
                    .collect();
                if is_planar {
                    let plane_len = floats.len() / channels;
                    let frames = num_frames.min(plane_len);
                    for i in 0..frames {
                        let l = floats[i];
                        let r = if channels >= 2 {
                            floats[plane_len + i]
                        } else {
                            l
                        };
                        accum.push(f32_to_i16(l));
                        accum.push(f32_to_i16(r));
                    }
                } else {
                    let frames = num_frames.min(floats.len() / channels);
                    for i in 0..frames {
                        let l = floats[i * channels];
                        let r = if channels >= 2 {
                            floats[i * channels + 1]
                        } else {
                            l
                        };
                        accum.push(f32_to_i16(l));
                        accum.push(f32_to_i16(r));
                    }
                }
            } else if is_signed_int && asbd.bits_per_channel == 16 {
                let ints: Vec<i16> = scratch
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(i16::from_le_bytes)
                    .collect();
                if is_planar {
                    let plane_len = ints.len() / channels;
                    let frames = num_frames.min(plane_len);
                    for i in 0..frames {
                        let l = ints[i];
                        let r = if channels >= 2 {
                            ints[plane_len + i]
                        } else {
                            l
                        };
                        accum.push(l);
                        accum.push(r);
                    }
                } else {
                    let frames = num_frames.min(ints.len() / channels);
                    for i in 0..frames {
                        let l = ints[i * channels];
                        let r = if channels >= 2 {
                            ints[i * channels + 1]
                        } else {
                            l
                        };
                        accum.push(l);
                        accum.push(r);
                    }
                }
            }

            let chunk_samples = AUDIO_CHUNK_FRAMES * usize::from(AUDIO_CHANNELS);
            while accum.len() >= chunk_samples {
                let chunk: Vec<i16> = accum.drain(..chunk_samples).collect();
                let _ = audio_tx.try_send(chunk);
            }
        }
    }
}

#[inline(always)]
fn f32_to_i16(v: f32) -> i16 {
    (v.clamp(-1.0, 1.0) * 32767.0) as i16
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SharpraySckStreamOutput"]
    #[ivars = SharpraySckOutputVars]
    struct SharpraySckOutput;

    unsafe impl NSObjectProtocol for SharpraySckOutput {}

    unsafe impl SCStreamOutput for SharpraySckOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        #[allow(non_snake_case)]
        unsafe fn stream_didOutputSampleBuffer_ofType(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            of_type: SCStreamOutputType,
        ) {
            if of_type == SCStreamOutputType::Screen {
                unsafe { self.ivars().handle_video(sample_buffer) };
            } else if of_type == SCStreamOutputType::Audio {
                unsafe { self.ivars().handle_audio(sample_buffer) };
            }
        }
    }
);

impl SharpraySckOutput {
    fn new(vars: SharpraySckOutputVars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(vars);
        unsafe { msg_send![super(this), init] }
    }
}

pub struct MacSckCapturer {
    stream: Retained<SCStream>,
    _output: Retained<SharpraySckOutput>,
    _video_queue: Retained<DispatchQueue>,
    _audio_queue: Retained<DispatchQueue>,
    running: Arc<AtomicBool>,
    video_rx: std::sync::mpsc::Receiver<Yuv420pFrame>,
    window_id: Option<u32>,
    target_rect: SharedTargetRect,
    last_bounds_poll: Instant,
    last_frame: Option<Yuv420pFrame>,
}

// SAFETY: Owned exclusively by the capture thread (`&mut self`), while callbacks run on dedicated serial queues.
unsafe impl Send for MacSckCapturer {}

impl MacSckCapturer {
    pub fn try_new(
        preset: CapturePreset,
        target: &CaptureTarget,
        audio_tx: Option<AudioChunkSender>,
        audio_enabled: Arc<AtomicBool>,
        target_rect: SharedTargetRect,
    ) -> anyhow::Result<Self> {
        let content = fetch_shareable_content()?;
        let (max_width, max_height) = preset.dimensions();
        let own_pid = std::process::id() as i32;

        let (filter, src_w, src_h, window_id) = match target {
            CaptureTarget::PrimaryDisplay => {
                let displays = unsafe { content.displays() };
                let display = displays
                    .iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no shareable display found"))?;
                let excluded: Vec<Retained<SCWindow>> = unsafe {
                    content
                        .windows()
                        .iter()
                        .filter(|w| {
                            w.owningApplication()
                                .is_some_and(|app| app.processID() == own_pid)
                        })
                        .collect()
                };
                let excluded_arr = NSArray::from_retained_slice(&excluded);
                let w = unsafe { display.width().max(2) as u32 };
                let h = unsafe { display.height().max(2) as u32 };
                let filter = unsafe {
                    SCContentFilter::initWithDisplay_excludingWindows(
                        SCContentFilter::alloc(),
                        &display,
                        &excluded_arr,
                    )
                };
                if let Ok(mut g) = target_rect.lock() {
                    *g = None;
                }
                (filter, w, h, None)
            }
            CaptureTarget::Window { id, label } => {
                let windows = unsafe { content.windows() };
                let sc_win = windows
                    .iter()
                    .find(|w| unsafe { w.windowID() } == *id)
                    .ok_or_else(|| anyhow::anyhow!("window '{label}' is no longer open"))?;
                let rect = unsafe { sc_win.frame() };
                let w = (rect.size.width.round() as u32).max(2);
                let h = (rect.size.height.round() as u32).max(2);
                if let Ok(mut g) = target_rect.lock() {
                    *g = Some(TargetScreenRect {
                        x: rect.origin.x.round() as i32,
                        y: rect.origin.y.round() as i32,
                        width: w,
                        height: h,
                    });
                }
                let filter = unsafe {
                    SCContentFilter::initWithDesktopIndependentWindow(
                        SCContentFilter::alloc(),
                        &sc_win,
                    )
                };
                (filter, w, h, Some(*id))
            }
        };

        let (out_w, out_h) = compute_scaled_even_dimensions(src_w, src_h, max_width, max_height);
        let config = unsafe {
            let cfg = SCStreamConfiguration::new();
            cfg.setWidth(out_w);
            cfg.setHeight(out_h);
            cfg.setPixelFormat(PIXEL_FORMAT_32BGRA);
            cfg.setScalesToFit(false);
            cfg.setShowsCursor(true);
            cfg.setQueueDepth(3);
            cfg.setMinimumFrameInterval(CMTime::new(1, i32::from(preset.fps())));
            if audio_tx.is_some() {
                cfg.setCapturesAudio(true);
                cfg.setSampleRate(AUDIO_SAMPLE_RATE as isize);
                cfg.setChannelCount(AUDIO_CHANNELS as isize);
                cfg.setExcludesCurrentProcessAudio(true);
            }
            cfg
        };

        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                None,
            )
        };

        let (video_tx, video_rx) = sync_channel(2);
        let running = Arc::new(AtomicBool::new(true));
        let output = SharpraySckOutput::new(SharpraySckOutputVars {
            running: running.clone(),
            max_width,
            max_height,
            video_tx,
            audio_tx: audio_tx.clone(),
            audio_enabled,
            audio_accum: Mutex::new(Vec::with_capacity(2048)),
            raw_audio_scratch: Mutex::new(Vec::with_capacity(8192)),
        });

        let video_queue: Retained<DispatchQueue> =
            DispatchQueue::new("sharpray.sck.video", DispatchQueueAttr::SERIAL).into();
        let audio_queue: Retained<DispatchQueue> =
            DispatchQueue::new("sharpray.sck.audio", DispatchQueueAttr::SERIAL).into();

        let proto: &ProtocolObject<dyn SCStreamOutput> = ProtocolObject::from_ref(&*output);
        unsafe {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    proto,
                    SCStreamOutputType::Screen,
                    Some(&video_queue),
                )
                .map_err(|e| anyhow::anyhow!("{}", e.localizedDescription()))?;

            if audio_tx.is_some()
                && let Err(e) = stream.addStreamOutput_type_sampleHandlerQueue_error(
                    proto,
                    SCStreamOutputType::Audio,
                    Some(&audio_queue),
                )
            {
                warn!(
                    "ScreenCaptureKit audio stream attachment unavailable ({}); continuing video-only",
                    e.localizedDescription()
                );
            }
        }

        let (start_tx, start_rx) = sync_channel::<Result<(), String>>(1);
        let start_block = RcBlock::new(move |err: *mut NSError| {
            let res = if err.is_null() {
                Ok(())
            } else {
                Err(unsafe { (*err).localizedDescription().to_string() })
            };
            let _ = start_tx.send(res);
        });
        unsafe {
            stream.startCaptureWithCompletionHandler(Some(&start_block));
        }
        match start_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(msg)) => {
                running.store(false, Ordering::Release);
                anyhow::bail!("ScreenCaptureKit start failed: {msg}");
            }
            Err(_) => {
                running.store(false, Ordering::Release);
                anyhow::bail!("ScreenCaptureKit start timed out");
            }
        }

        info!("Started macOS ScreenCaptureKit stream ({target:?}, {preset:?})");
        Ok(Self {
            stream,
            _output: output,
            _video_queue: video_queue,
            _audio_queue: audio_queue,
            running,
            video_rx,
            window_id,
            target_rect,
            last_bounds_poll: Instant::now(),
            last_frame: None,
        })
    }

    fn refresh_window_bounds_if_needed(&mut self) {
        let Some(win_id) = self.window_id else {
            return;
        };
        if self.last_bounds_poll.elapsed() < Duration::from_millis(350) {
            return;
        }
        self.last_bounds_poll = Instant::now();
        if let Ok(windows) = xcap::Window::all()
            && let Some(w) = windows.into_iter().find(|w| w.id().ok() == Some(win_id))
            && let (Ok(x), Ok(y), Ok(width), Ok(height)) = (w.x(), w.y(), w.width(), w.height())
            && width >= 2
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
}

impl Drop for MacSckCapturer {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        let (tx, rx) = sync_channel::<()>(1);
        let handler = RcBlock::new(move |_err: *mut NSError| {
            let _ = tx.send(());
        });
        unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(&handler));
        }
        let _ = rx.recv_timeout(Duration::from_millis(600));
    }
}

impl ScreenCapturer for MacSckCapturer {
    fn next_frame(&mut self) -> anyhow::Result<Yuv420pFrame> {
        self.refresh_window_bounds_if_needed();
        match self.video_rx.recv_timeout(Duration::from_millis(32)) {
            Ok(mut frame) => {
                // Drain any queued older frame so latency stays bounded to the newest compositor frame.
                while let Ok(newer) = self.video_rx.try_recv() {
                    frame = newer;
                }
                self.last_frame = Some(frame.clone());
                Ok(frame)
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(mut cached) = self.last_frame.clone() {
                    cached.capture_timestamp_us = now_micros();
                    Ok(cached)
                } else {
                    anyhow::bail!("waiting for initial ScreenCaptureKit frame")
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                anyhow::bail!("ScreenCaptureKit stream disconnected")
            }
        }
    }
}
