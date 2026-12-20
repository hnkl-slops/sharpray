//! Windows `Windows.Graphics.Capture` (D3D11) persistent 60fps single-window capturer.

use std::ffi::c_void;
use std::mem;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tracing::info;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::IsWindow;
use windows::core::{IInspectable, Interface, factory};

use crate::{
    CapturePreset, ScreenCapturer, SharedTargetRect, TargetScreenRect, Yuv420pFrame,
    bgra_strided_to_scaled_yuv420p, now_micros,
};

fn query_hwnd_rect(hwnd: HWND) -> Option<TargetScreenRect> {
    let mut rect = RECT::default();
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast::<c_void>(),
            mem::size_of::<RECT>() as u32,
        )
    };
    if ok.is_err() {
        return None;
    }
    let w = (rect.right - rect.left).max(0) as u32;
    let h = (rect.bottom - rect.top).max(0) as u32;
    if w < 2 || h < 2 {
        return None;
    }
    Some(TargetScreenRect {
        x: rect.left,
        y: rect.top,
        width: w,
        height: h,
    })
}

pub struct WindowsWgcWindowCapturer {
    hwnd_raw: Option<usize>,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    running: Arc<AtomicBool>,
    rx: Receiver<Yuv420pFrame>,
    target_rect: SharedTargetRect,
    last_bounds_poll: Instant,
    last_frame: Option<Yuv420pFrame>,
}

// SAFETY: Accessed exclusively by the dedicated capture thread via `&mut self`.
unsafe impl Send for WindowsWgcWindowCapturer {}

impl WindowsWgcWindowCapturer {
    pub fn try_new_primary_monitor(
        preset: CapturePreset,
        target_rect: SharedTargetRect,
    ) -> anyhow::Result<Self> {
        let h_monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        if h_monitor.0.is_null() {
            anyhow::bail!("primary monitor handle unavailable");
        }
        if let Ok(mut g) = target_rect.lock() {
            *g = None;
        }
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(h_monitor)? };
        Self::try_new_with_item(preset, item, None, "primary monitor", target_rect)
    }

    pub fn try_new(
        preset: CapturePreset,
        window_id: u32,
        label: &str,
        target_rect: SharedTargetRect,
    ) -> anyhow::Result<Self> {
        let hwnd = HWND(window_id as usize as *mut c_void);
        if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            anyhow::bail!("window '{label}' is no longer open");
        }

        if let Some(rect) = query_hwnd_rect(hwnd)
            && let Ok(mut g) = target_rect.lock()
        {
            *g = Some(rect);
        }

        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd)? };
        Self::try_new_with_item(preset, item, Some(window_id as usize), label, target_rect)
    }

    fn try_new_with_item(
        preset: CapturePreset,
        item: GraphicsCaptureItem,
        hwnd_raw: Option<usize>,
        label: &str,
        target_rect: SharedTargetRect,
    ) -> anyhow::Result<Self> {
        let mut d3d_device_opt: Option<ID3D11Device> = None;
        let mut d3d_ctx_opt: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_device_opt),
                None,
                Some(&mut d3d_ctx_opt),
            )?;
        }
        let d3d_device = d3d_device_opt.ok_or_else(|| anyhow::anyhow!("D3D11CreateDevice null"))?;
        let d3d_context =
            d3d_ctx_opt.ok_or_else(|| anyhow::anyhow!("D3D11 immediate context null"))?;
        let dxgi_device: IDXGIDevice = d3d_device.cast()?;
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)? };
        let winrt_d3d_device: IDirect3DDevice = inspectable.cast()?;

        let initial_size = item.Size()?;
        if initial_size.Width < 2 || initial_size.Height < 2 {
            anyhow::bail!("capture target '{label}' is minimized or empty");
        }

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_d3d_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            initial_size,
        )?;

        let (tx, rx) = sync_channel::<Yuv420pFrame>(2);
        let running = Arc::new(AtomicBool::new(true));
        let cb_running = running.clone();
        let (max_width, max_height) = preset.dimensions();
        let tracked_pool_size = Mutex::new(initial_size);

        frame_pool.FrameArrived(
            &TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
                move |pool_ref, _| {
                    if !cb_running.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let Some(pool) = pool_ref.as_ref() else {
                        return Ok(());
                    };
                    let Ok(frame) = pool.TryGetNextFrame() else {
                        return Ok(());
                    };

                    let content_size = frame.ContentSize().unwrap_or(SizeInt32 {
                        Width: 0,
                        Height: 0,
                    });
                    let mut need_recreate = false;
                    if content_size.Width >= 2
                        && content_size.Height >= 2
                        && let Ok(guard) = tracked_pool_size.lock()
                        && (content_size.Width != guard.Width
                            || content_size.Height != guard.Height)
                    {
                        need_recreate = true;
                    }

                    if let Ok(surface) = frame.Surface()
                        && let Ok(access) = surface.cast::<IDirect3DDxgiInterfaceAccess>()
                        && let Ok(src_tex) = unsafe { access.GetInterface::<ID3D11Texture2D>() }
                    {
                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        unsafe { src_tex.GetDesc(&mut desc) };
                        let copy_w = (content_size.Width.max(0) as u32).min(desc.Width).max(
                            if content_size.Width <= 0 {
                                desc.Width
                            } else {
                                0
                            },
                        );
                        let copy_h = (content_size.Height.max(0) as u32).min(desc.Height).max(
                            if content_size.Height <= 0 {
                                desc.Height
                            } else {
                                0
                            },
                        );

                        if copy_w >= 2 && copy_h >= 2 {
                            let mut staging_desc = desc;
                            staging_desc.Width = copy_w;
                            staging_desc.Height = copy_h;
                            staging_desc.BindFlags = 0;
                            staging_desc.MiscFlags = 0;
                            staging_desc.Usage = D3D11_USAGE_STAGING;
                            staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;

                            let mut staging_opt: Option<ID3D11Texture2D> = None;
                            if unsafe {
                                d3d_device.CreateTexture2D(
                                    &staging_desc,
                                    None,
                                    Some(&mut staging_opt),
                                )
                            }
                            .is_ok()
                                && let Some(staging) = staging_opt
                                && let (Ok(dst_res), Ok(src_res)) = (
                                    staging.cast::<ID3D11Resource>(),
                                    src_tex.cast::<ID3D11Resource>(),
                                )
                            {
                                let roi = D3D11_BOX {
                                    left: 0,
                                    top: 0,
                                    right: copy_w,
                                    bottom: copy_h,
                                    front: 0,
                                    back: 1,
                                };
                                unsafe {
                                    d3d_context.CopySubresourceRegion(
                                        Some(&dst_res),
                                        0,
                                        0,
                                        0,
                                        0,
                                        Some(&src_res),
                                        0,
                                        Some(&roi),
                                    );
                                }
                                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                                if unsafe {
                                    d3d_context.Map(
                                        Some(&dst_res),
                                        0,
                                        D3D11_MAP_READ,
                                        0,
                                        Some(&mut mapped),
                                    )
                                }
                                .is_ok()
                                {
                                    let stride = mapped.RowPitch as usize;
                                    let total = (copy_h as usize - 1)
                                        .saturating_mul(stride)
                                        .saturating_add(copy_w as usize * 4);
                                    if !mapped.pData.is_null() && stride >= copy_w as usize * 4 {
                                        let bgra = unsafe {
                                            slice::from_raw_parts(mapped.pData.cast::<u8>(), total)
                                        };
                                        let yuv = bgra_strided_to_scaled_yuv420p(
                                            0,
                                            now_micros(),
                                            copy_w,
                                            copy_h,
                                            stride,
                                            bgra,
                                            max_width,
                                            max_height,
                                        );
                                        let _ = tx.try_send(yuv);
                                    }
                                    unsafe {
                                        d3d_context.Unmap(Some(&dst_res), 0);
                                    }
                                }
                            }
                        }
                    }

                    let _ = frame.Close();

                    if need_recreate {
                        if let Ok(mut guard) = tracked_pool_size.lock() {
                            *guard = content_size;
                        }
                        if let Ok(dxgi_dev) = d3d_device.cast::<IDXGIDevice>()
                            && let Ok(insp) =
                                unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev) }
                            && let Ok(winrt_dev) = insp.cast::<IDirect3DDevice>()
                        {
                            let _ = pool.Recreate(
                                &winrt_dev,
                                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                                2,
                                content_size,
                            );
                        }
                    }
                    Ok(())
                },
            ),
        )?;

        let session = frame_pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(true);
        let fps = u32::from(preset.fps().max(1));
        let _ = session.SetMinUpdateInterval(Duration::from_secs_f64(0.5 / f64::from(fps)).into());
        session.StartCapture()?;

        info!("Started Windows WGC capture stream ('{label}', {preset:?}, cursor=on)");
        Ok(Self {
            hwnd_raw,
            frame_pool,
            session,
            running,
            rx,
            target_rect,
            last_bounds_poll: Instant::now(),
            last_frame: None,
        })
    }

    fn refresh_bounds(&mut self) {
        let Some(hwnd_raw) = self.hwnd_raw else {
            return;
        };
        if self.last_bounds_poll.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.last_bounds_poll = Instant::now();
        let hwnd = HWND(hwnd_raw as *mut c_void);
        if let Some(rect) = query_hwnd_rect(hwnd)
            && let Ok(mut g) = self.target_rect.lock()
        {
            *g = Some(rect);
        }
    }
}

impl Drop for WindowsWgcWindowCapturer {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}

impl ScreenCapturer for WindowsWgcWindowCapturer {
    fn next_frame(&mut self) -> anyhow::Result<Yuv420pFrame> {
        self.refresh_bounds();
        match self.rx.recv_timeout(Duration::from_millis(32)) {
            Ok(mut frame) => {
                while let Ok(newer) = self.rx.try_recv() {
                    frame = newer;
                }
                self.last_frame = Some(frame.clone());
                Ok(frame)
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(hwnd_raw) = self.hwnd_raw {
                    let hwnd = HWND(hwnd_raw as *mut c_void);
                    if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
                        anyhow::bail!("shared window was closed");
                    }
                }
                if let Some(mut cached) = self.last_frame.clone() {
                    cached.capture_timestamp_us = now_micros();
                    Ok(cached)
                } else {
                    anyhow::bail!("waiting for initial WGC window frame")
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                anyhow::bail!("WGC window capture disconnected")
            }
        }
    }
}
