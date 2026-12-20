//! Direct low-latency `wgpu` YUV420P -> RGB WGSL render pass.
//!
//! Draws the decoded video stream directly to the swapchain `TextureView` in Pass 1
//! before `iced_wgpu` composites the translucent HUD overlay in Pass 2 (`clear_color = None`).

use bytemuck::{Pod, Zeroable};
use sharpray_capture::Yuv420pFrame;

const YUV_WGSL: &str = r#"
struct VideoUniform {
    scale_x: f32,
    scale_y: f32,
    is_srgb_surface: u32,
    _pad1: u32,
};

@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var u_tex: texture_2d<f32>;
@group(0) @binding(2) var v_tex: texture_2d<f32>;
@group(0) @binding(3) var tex_sampler: sampler;
@group(0) @binding(4) var<uniform> params: VideoUniform;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    // Fullscreen triangle covering [-1, 1] without any vertex buffer.
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(lo, hi, c > vec3<f32>(0.04045));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Aspect-ratio-preserving letterbox remap around center (0.5, 0.5).
    let centered = (in.uv - vec2<f32>(0.5, 0.5)) / vec2<f32>(params.scale_x, params.scale_y)
        + vec2<f32>(0.5, 0.5);

    if (centered.x < 0.0 || centered.x > 1.0 || centered.y < 0.0 || centered.y > 1.0) {
        let bg = vec3<f32>(0.03, 0.035, 0.045);
        let out_bg = select(bg, srgb_to_linear(bg), params.is_srgb_surface != 0u);
        return vec4<f32>(out_bg, 1.0);
    }

    let y = textureSample(y_tex, tex_sampler, centered).r;
    let u = textureSample(u_tex, tex_sampler, centered).r - (128.0 / 255.0);
    let v = textureSample(v_tex, tex_sampler, centered).r - (128.0 / 255.0);

    // BT.709 limited-range Y'CbCr -> gamma-encoded sRGB R'G'B'.
    let y_srgb = max((y - (16.0 / 255.0)) * (255.0 / 219.0), 0.0);
    let r = y_srgb + 1.792741 * v;
    let g = y_srgb - 0.213249 * u - 0.532909 * v;
    let b = y_srgb + 2.112402 * u;
    let srgb = clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0));

    // `*Srgb` swapchain surfaces automatically apply linear->sRGB gamma on write;
    // linearize here so gamma is not applied twice (which lifts dark/near-black tones).
    let out_rgb = select(srgb, srgb_to_linear(srgb), params.is_srgb_surface != 0u);
    return vec4<f32>(out_rgb, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct VideoUniform {
    scale_x: f32,
    scale_y: f32,
    is_srgb_surface: u32,
    _pad1: u32,
}

struct PlaneTextures {
    width: u32,
    height: u32,
    y_tex: wgpu::Texture,
    u_tex: wgpu::Texture,
    v_tex: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

pub struct YuvVideoPass {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    is_srgb_surface: bool,
    planes: Option<PlaneTextures>,
    last_uploaded_frame_id: u64,
}

impl YuvVideoPass {
    pub fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sharpray_yuv_shader"),
            source: wgpu::ShaderSource::Wgsl(YUV_WGSL.into()),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sharpray_yuv_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sharpray_yuv_uniform"),
            size: std::mem::size_of::<VideoUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sharpray_yuv_bgl"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sharpray_yuv_pipeline_layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sharpray_yuv_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        Self {
            pipeline,
            bind_group_layout,
            sampler,
            uniform_buffer,
            is_srgb_surface: surface_format.is_srgb(),
            planes: None,
            last_uploaded_frame_id: 0,
        }
    }

    pub fn upload_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &Yuv420pFrame,
    ) {
        if frame.frame_id == self.last_uploaded_frame_id && self.planes.is_some() {
            return;
        }
        self.last_uploaded_frame_id = frame.frame_id;

        let needs_recreate = self
            .planes
            .as_ref()
            .is_none_or(|p| p.width != frame.width || p.height != frame.height);

        if needs_recreate {
            let make_plane = |label: &str, w: u32, h: u32| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: w.max(2),
                        height: h.max(2),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            };

            let y_tex = make_plane("sharpray_y_plane", frame.width, frame.height);
            let u_tex = make_plane("sharpray_u_plane", frame.width / 2, frame.height / 2);
            let v_tex = make_plane("sharpray_v_plane", frame.width / 2, frame.height / 2);

            let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
            let u_view = u_tex.create_view(&wgpu::TextureViewDescriptor::default());
            let v_view = v_tex.create_view(&wgpu::TextureViewDescriptor::default());

            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("sharpray_yuv_bg"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&y_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&u_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&v_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.uniform_buffer.as_entire_binding(),
                    },
                ],
            });

            self.planes = Some(PlaneTextures {
                width: frame.width,
                height: frame.height,
                y_tex,
                u_tex,
                v_tex,
                bind_group,
            });
        }

        let Some(planes) = &self.planes else {
            return;
        };

        let upload = |tex: &wgpu::Texture, w: u32, h: u32, data: &[u8]| {
            if data.len() < (w * h) as usize {
                return;
            }
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        };

        upload(&planes.y_tex, frame.width, frame.height, &frame.y_plane);
        upload(
            &planes.u_tex,
            frame.width / 2,
            frame.height / 2,
            &frame.u_plane,
        );
        upload(
            &planes.v_tex,
            frame.width / 2,
            frame.height / 2,
            &frame.v_plane,
        );
    }

    pub fn draw(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        surface_width: u32,
        surface_height: u32,
    ) {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("sharpray_video_encoder"),
        });

        if let Some(planes) = &self.planes {
            let win_aspect = surface_width.max(1) as f32 / surface_height.max(1) as f32;
            let vid_aspect = planes.width.max(1) as f32 / planes.height.max(1) as f32;
            let (scale_x, scale_y) = if win_aspect > vid_aspect {
                (vid_aspect / win_aspect, 1.0)
            } else {
                (1.0, win_aspect / vid_aspect)
            };
            let uniform = VideoUniform {
                scale_x,
                scale_y,
                is_srgb_surface: u32::from(self.is_srgb_surface),
                _pad1: 0,
            };
            queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniform));
        }

        let clear_color = if self.is_srgb_surface {
            wgpu::Color {
                r: 0.0023,
                g: 0.0027,
                b: 0.0035,
                a: 1.0,
            }
        } else {
            wgpu::Color {
                r: 0.03,
                g: 0.035,
                b: 0.045,
                a: 1.0,
            }
        };

        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sharpray_video_rpass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            if let Some(planes) = &self.planes {
                rpass.set_pipeline(&self.pipeline);
                rpass.set_bind_group(0, &planes.bind_group, &[]);
                rpass.draw(0..3, 0..1);
            }
        }

        queue.submit([encoder.finish()]);
    }

    /// Maps a logical window coordinate `(x, y)` inside `(win_w, win_h)` onto the letterboxed
    /// video frame area in normalized `0..=65535` coordinates (or `None` if outside the video rect).
    pub fn map_point_to_video_norm(
        &self,
        x: f32,
        y: f32,
        win_w: f32,
        win_h: f32,
    ) -> Option<(u16, u16)> {
        if win_w <= 1.0 || win_h <= 1.0 {
            return None;
        }
        let (vid_w, vid_h) = self
            .planes
            .as_ref()
            .map(|p| (p.width.max(1) as f32, p.height.max(1) as f32))
            .unwrap_or((16.0, 9.0));

        let win_aspect = win_w / win_h;
        let vid_aspect = vid_w / vid_h;
        let (scale_x, scale_y) = if win_aspect > vid_aspect {
            (vid_aspect / win_aspect, 1.0)
        } else {
            (1.0, win_aspect / vid_aspect)
        };

        let u = ((x / win_w) - 0.5) / scale_x + 0.5;
        let v = ((y / win_h) - 0.5) / scale_y + 0.5;
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return None;
        }
        Some((
            (u * 65535.0).round().clamp(0.0, 65535.0) as u16,
            (v * 65535.0).round().clamp(0.0, 65535.0) as u16,
        ))
    }
}
