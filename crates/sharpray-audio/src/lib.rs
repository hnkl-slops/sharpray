//! Low-latency game audio capture and client playback for Sharpray:
//! - Client playback (`AudioPlayer`): `cpal` on Windows (WASAPI), Linux (ALSA), and macOS (CoreAudio)
//!   with adaptive drift-clamped jitter buffering and instant mute toggle.
//! - Host system/game audio capture (`HostSystemAudioCapturer`):
//!   - Windows: `cpal` WASAPI loopback on the default output device (zero virtual audio drivers)
//!   - Linux: PipeWire / PulseAudio `@DEFAULT_MONITOR@` loopback (`parec`) or ALSA monitor device
//!   - macOS: Captured directly alongside the shared window/screen by `ScreenCaptureKit` in `sharpray-capture`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(any(target_os = "windows", target_os = "linux"))]
use cpal::Sample;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
#[cfg(any(target_os = "windows", target_os = "linux"))]
use sharpray_protocol::{AUDIO_CHANNELS, AUDIO_CHUNK_FRAMES};
use sharpray_protocol::{AUDIO_SAMPLE_RATE, AudioPacket};
use tracing::{info, warn};

struct AudioJitterQueue {
    /// Interleaved stereo `f32` samples at `device_sample_rate`.
    samples: VecDeque<f32>,
    primed: bool,
    last_seq: Option<u32>,
}

/// Thread-safe (`Send + Sync + Clone`) client game audio output stream.
#[derive(Clone)]
pub struct AudioPlayer {
    inner: Arc<AudioPlayerInner>,
}

struct AudioPlayerInner {
    queue: Arc<Mutex<AudioJitterQueue>>,
    muted: Arc<AtomicBool>,
    device_sample_rate: u32,
    _stop_tx: Option<std::sync::mpsc::Sender<()>>,
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlayer {
    pub fn new() -> Self {
        let queue = Arc::new(Mutex::new(AudioJitterQueue {
            samples: VecDeque::with_capacity(16_384),
            primed: false,
            last_seq: None,
        }));
        let muted = Arc::new(AtomicBool::new(false));

        let (init_tx, init_rx) = channel::<Option<u32>>();
        let (stop_tx, stop_rx) = channel::<()>();

        let thread_queue = queue.clone();
        let thread_muted = muted.clone();

        let spawned = std::thread::Builder::new()
            .name("sharpray-audio-out".into())
            .spawn(move || {
                let host = cpal::default_host();
                let Some(device) = host.default_output_device() else {
                    let _ = init_tx.send(None);
                    return;
                };
                let Ok(supported) = device.default_output_config() else {
                    let _ = init_tx.send(None);
                    return;
                };

                let sample_format = supported.sample_format();
                let cfg: StreamConfig = supported.into();
                let sample_rate = cfg.sample_rate.max(8_000);
                let out_channels = usize::from(cfg.channels.max(1));

                let stream_res = match sample_format {
                    SampleFormat::F32 => build_out_stream::<f32>(
                        &device,
                        &cfg,
                        out_channels,
                        sample_rate,
                        thread_queue,
                        thread_muted,
                    ),
                    SampleFormat::I16 => build_out_stream::<i16>(
                        &device,
                        &cfg,
                        out_channels,
                        sample_rate,
                        thread_queue,
                        thread_muted,
                    ),
                    SampleFormat::U16 => build_out_stream::<u16>(
                        &device,
                        &cfg,
                        out_channels,
                        sample_rate,
                        thread_queue,
                        thread_muted,
                    ),
                    _ => Err(anyhow::anyhow!("unsupported output sample format")),
                };

                match stream_res {
                    Ok(stream) => {
                        if let Err(err) = stream.play() {
                            warn!("Audio output play failed: {err}");
                            let _ = init_tx.send(None);
                            return;
                        }
                        info!(
                            "Started client game audio output ({} Hz, {} ch)",
                            sample_rate, out_channels
                        );
                        let _ = init_tx.send(Some(sample_rate));
                        let _ = stop_rx.recv();
                    }
                    Err(err) => {
                        warn!("Audio output stream unavailable: {err:#}");
                        let _ = init_tx.send(None);
                    }
                }
            });

        let device_sample_rate = if spawned.is_ok() {
            init_rx
                .recv_timeout(Duration::from_secs(2))
                .ok()
                .flatten()
                .unwrap_or(AUDIO_SAMPLE_RATE)
        } else {
            AUDIO_SAMPLE_RATE
        };

        Self {
            inner: Arc::new(AudioPlayerInner {
                queue,
                muted,
                device_sample_rate,
                _stop_tx: Some(stop_tx),
            }),
        }
    }

    pub fn set_muted(&self, muted: bool) {
        self.inner.muted.store(muted, Ordering::Relaxed);
        if muted && let Ok(mut q) = self.inner.queue.lock() {
            q.samples.clear();
            q.primed = false;
        }
    }

    pub fn is_muted(&self) -> bool {
        self.inner.muted.load(Ordering::Relaxed)
    }

    pub fn push_packet(&self, pkt: &AudioPacket) {
        if self.is_muted() || pkt.samples.is_empty() || pkt.channels == 0 {
            return;
        }

        let stereo_in = to_stereo_f32(&pkt.samples, pkt.channels);
        let resampled = resample_stereo(
            &stereo_in,
            pkt.sample_rate.max(8_000),
            self.inner.device_sample_rate,
        );

        let Ok(mut q) = self.inner.queue.lock() else {
            return;
        };

        if let Some(prev) = q.last_seq {
            let diff = pkt.seq.wrapping_sub(prev);
            if diff == 0 || diff >= 0x8000_0000 {
                // Drop duplicate or out-of-order audio datagram
                return;
            }
        }
        q.last_seq = Some(pkt.seq);

        q.samples.extend(resampled);

        // Cap buffered audio to ~75ms so network jitter bursts never introduce permanent A/V sync drift.
        let max_stereo_samples = ((self.inner.device_sample_rate as usize * 75) / 1000) * 2;
        if q.samples.len() > max_stereo_samples {
            let target_samples = ((self.inner.device_sample_rate as usize * 35) / 1000) * 2;
            let drop_count = (q.samples.len() - target_samples) & !1;
            q.samples.drain(..drop_count);
        }
    }
}

fn build_out_stream<T>(
    device: &cpal::Device,
    cfg: &StreamConfig,
    out_channels: usize,
    sample_rate: u32,
    queue: Arc<Mutex<AudioJitterQueue>>,
    muted: Arc<AtomicBool>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    // Wait for ~20ms of audio before starting playout after silence to prevent crackle.
    let prime_samples = ((sample_rate as usize * 20) / 1000) * 2;

    let stream = device.build_output_stream(
        *cfg,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            if muted.load(Ordering::Relaxed) {
                for s in data.iter_mut() {
                    *s = T::EQUILIBRIUM;
                }
                return;
            }

            let Ok(mut q) = queue.lock() else {
                for s in data.iter_mut() {
                    *s = T::EQUILIBRIUM;
                }
                return;
            };

            if !q.primed {
                if q.samples.len() < prime_samples {
                    for s in data.iter_mut() {
                        *s = T::EQUILIBRIUM;
                    }
                    return;
                }
                q.primed = true;
            }

            for frame in data.chunks_mut(out_channels) {
                if q.samples.len() >= 2 {
                    let l = q.samples.pop_front().unwrap_or(0.0);
                    let r = q.samples.pop_front().unwrap_or(0.0);
                    if out_channels == 1 {
                        frame[0] = T::from_sample((l + r) * 0.5);
                    } else {
                        frame[0] = T::from_sample(l);
                        frame[1] = T::from_sample(r);
                        for extra in &mut frame[2..] {
                            *extra = T::EQUILIBRIUM;
                        }
                    }
                } else {
                    q.primed = false;
                    for s in frame.iter_mut() {
                        *s = T::EQUILIBRIUM;
                    }
                }
            }
        },
        move |err| {
            warn!("Audio playback stream error: {err}");
        },
        None,
    )?;
    Ok(stream)
}

/// Host-side system/game audio loopback capturer for Windows (WASAPI) and Linux (PipeWire/Pulse/ALSA).
/// On macOS, game audio is captured directly by `ScreenCaptureKit` inside `sharpray-capture`.
pub struct HostSystemAudioCapturer {
    stop_flag: Arc<AtomicBool>,
}

impl HostSystemAudioCapturer {
    pub fn start(tx: SyncSender<Vec<i16>>, enabled: Arc<AtomicBool>) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));

        #[cfg(target_os = "windows")]
        spawn_windows_wasapi_loopback(tx, enabled, stop_flag.clone());

        #[cfg(target_os = "linux")]
        spawn_linux_monitor_loopback(tx, enabled, stop_flag.clone());

        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let _ = (tx, enabled);

        Self { stop_flag }
    }
}

impl Drop for HostSystemAudioCapturer {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

#[cfg(target_os = "windows")]
fn spawn_windows_wasapi_loopback(
    tx: SyncSender<Vec<i16>>,
    enabled: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("sharpray-audio-loopback".into())
        .spawn(move || {
            let host = cpal::default_host();
            let Some(device) = host.default_output_device() else {
                warn!("No default audio output device found for WASAPI loopback");
                return;
            };
            // On WASAPI `eRender` devices, `default_output_config()` returns the speaker mix format,
            // and `build_input_stream` automatically activates `AUDCLNT_STREAMFLAGS_LOOPBACK`.
            let Ok(supported) = device.default_output_config() else {
                warn!("Could not query default output format for WASAPI loopback");
                return;
            };

            let sample_format = supported.sample_format();
            let cfg: StreamConfig = supported.into();
            let src_rate = cfg.sample_rate.max(8_000);
            let src_channels = cfg.channels.max(1);

            let accum = Arc::new(Mutex::new(Vec::<i16>::with_capacity(2048)));
            let stream_res = match sample_format {
                SampleFormat::F32 => build_loopback_in_stream::<f32>(
                    &device,
                    &cfg,
                    src_rate,
                    src_channels,
                    tx,
                    enabled,
                    accum,
                ),
                SampleFormat::I16 => build_loopback_in_stream::<i16>(
                    &device,
                    &cfg,
                    src_rate,
                    src_channels,
                    tx,
                    enabled,
                    accum,
                ),
                SampleFormat::U16 => build_loopback_in_stream::<u16>(
                    &device,
                    &cfg,
                    src_rate,
                    src_channels,
                    tx,
                    enabled,
                    accum,
                ),
                _ => Err(anyhow::anyhow!("unsupported loopback sample format")),
            };

            match stream_res {
                Ok(stream) => {
                    if let Err(err) = stream.play() {
                        warn!("WASAPI loopback start failed: {err}");
                        return;
                    }
                    info!(
                        "Started Windows WASAPI game audio loopback ({} Hz, {} ch)",
                        src_rate, src_channels
                    );
                    while !stop_flag.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                }
                Err(err) => {
                    warn!("WASAPI loopback stream unavailable: {err:#}");
                }
            }
        });
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn build_loopback_in_stream<T>(
    device: &cpal::Device,
    cfg: &StreamConfig,
    src_rate: u32,
    src_channels: u16,
    tx: SyncSender<Vec<i16>>,
    enabled: Arc<AtomicBool>,
    accum: Arc<Mutex<Vec<i16>>>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = usize::from(src_channels.max(1));
    let chunk_samples = AUDIO_CHUNK_FRAMES * usize::from(AUDIO_CHANNELS);

    let stream = device.build_input_stream(
        *cfg,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            if !enabled.load(Ordering::Relaxed) || data.is_empty() {
                return;
            }
            let frames = data.len() / ch;
            let mut stereo = Vec::with_capacity(frames * 2);
            for f in 0..frames {
                let base = f * ch;
                let l: f32 = data[base].to_sample();
                let r: f32 = if ch >= 2 {
                    data[base + 1].to_sample()
                } else {
                    l
                };
                stereo.push(l);
                stereo.push(r);
            }
            let resampled = resample_stereo(&stereo, src_rate, AUDIO_SAMPLE_RATE);
            let Ok(mut acc) = accum.lock() else {
                return;
            };
            for s in resampled {
                acc.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
            }
            while acc.len() >= chunk_samples {
                let pkt: Vec<i16> = acc.drain(..chunk_samples).collect();
                let _ = tx.try_send(pkt);
            }
        },
        move |err| {
            warn!("Host audio capture error: {err}");
        },
        None,
    )?;
    Ok(stream)
}

#[cfg(target_os = "linux")]
fn spawn_linux_monitor_loopback(
    tx: SyncSender<Vec<i16>>,
    enabled: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
) {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let _ = std::thread::Builder::new()
        .name("sharpray-audio-loopback".into())
        .spawn(move || {
            // 1. Prefer PipeWire-Pulse / PulseAudio `@DEFAULT_MONITOR@` via `parec` (zero user config).
            let parec = Command::new("parec")
                .args([
                    "--format=s16le",
                    "--rate=48000",
                    "--channels=2",
                    "--latency-msec=10",
                    "--device=@DEFAULT_MONITOR@",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();

            if let Ok(mut child) = parec
                && let Some(mut stdout) = child.stdout.take()
            {
                info!("Started Linux desktop audio capture via PulseAudio/PipeWire monitor");
                let chunk_samples = AUDIO_CHUNK_FRAMES * usize::from(AUDIO_CHANNELS);
                let mut byte_buf = vec![0u8; chunk_samples * 2];

                while !stop_flag.load(Ordering::Relaxed) {
                    if stdout.read_exact(&mut byte_buf).is_err() {
                        break;
                    }
                    if !enabled.load(Ordering::Relaxed) {
                        continue;
                    }
                    let samples: Vec<i16> = byte_buf
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .copied()
                        .map(i16::from_le_bytes)
                        .collect();
                    let _ = tx.try_send(samples);
                }
                let _ = child.kill();
                let _ = child.wait();
                return;
            }

            // 2. Fallback: look for an ALSA/CPAL input device exposing a monitor source.
            let host = cpal::default_host();
            let monitor_dev = host.input_devices().ok().and_then(|mut devs| {
                devs.find(|d| d.to_string().to_ascii_lowercase().contains("monitor"))
            });
            let Some(device) = monitor_dev else {
                warn!(
                    "Linux audio monitor unavailable (install pulseaudio-utils / pipewire-pulse for game audio sharing)"
                );
                return;
            };
            let Ok(supported) = device.default_input_config() else {
                return;
            };
            let fmt = supported.sample_format();
            let cfg: StreamConfig = supported.into();
            let rate = cfg.sample_rate.max(8_000);
            let ch = cfg.channels.max(1);
            let accum = Arc::new(Mutex::new(Vec::with_capacity(2048)));
            let stream_res = match fmt {
                SampleFormat::F32 => {
                    build_loopback_in_stream::<f32>(&device, &cfg, rate, ch, tx, enabled, accum)
                }
                SampleFormat::I16 => {
                    build_loopback_in_stream::<i16>(&device, &cfg, rate, ch, tx, enabled, accum)
                }
                SampleFormat::U16 => {
                    build_loopback_in_stream::<u16>(&device, &cfg, rate, ch, tx, enabled, accum)
                }
                _ => return,
            };
            if let Ok(stream) = stream_res
                && stream.play().is_ok()
            {
                while !stop_flag.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
        });
}

fn to_stereo_f32(samples: &[i16], channels: u8) -> Vec<f32> {
    let ch = usize::from(channels.max(1));
    let frames = samples.len() / ch;
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let l = f32::from(samples[i * ch]) / 32768.0;
        let r = if ch >= 2 {
            f32::from(samples[i * ch + 1]) / 32768.0
        } else {
            l
        };
        out.push(l);
        out.push(r);
    }
    out
}

pub fn resample_stereo(stereo: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if src_rate == dst_rate || stereo.len() < 4 {
        return stereo.to_vec();
    }
    let in_frames = stereo.len() / 2;
    let out_frames =
        ((in_frames as u64 * u64::from(dst_rate)) / u64::from(src_rate.max(1))) as usize;
    if out_frames == 0 {
        return Vec::new();
    }
    let ratio = f64::from(src_rate) / f64::from(dst_rate);
    let mut out = Vec::with_capacity(out_frames * 2);
    for o in 0..out_frames {
        let pos = o as f64 * ratio;
        let i0 = (pos.floor() as usize).min(in_frames - 1);
        let i1 = (i0 + 1).min(in_frames - 1);
        let frac = (pos - i0 as f64) as f32;

        let l = stereo[i0 * 2] + (stereo[i1 * 2] - stereo[i0 * 2]) * frac;
        let r = stereo[i0 * 2 + 1] + (stereo[i1 * 2 + 1] - stereo[i0 * 2 + 1]) * frac;
        out.push(l);
        out.push(r);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_resampler_preserves_48k_identity_and_scales_44k1() {
        let input: Vec<f32> = (0..480).map(|i| (i as f32 / 480.0) - 0.5).collect();
        let same = resample_stereo(&input, 48_000, 48_000);
        assert_eq!(same, input);

        let up = resample_stereo(&input, 44_100, 48_000);
        assert_eq!(up.len() % 2, 0);
        assert!(up.len() > input.len());
    }
}
