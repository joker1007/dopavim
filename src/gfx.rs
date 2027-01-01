//! wgpu renderer: background → sprites → bloom → composite.
use crate::text::{ATLAS, Upload};
use anyhow::{Context, Result, anyhow};
use bytemuck::{Pod, Zeroable};
use std::sync::Arc;
use wgpu::*;
use winit::window::Window;

const HDR: TextureFormat = TextureFormat::Rgba16Float;
const MIPS: usize = 6;

pub mod kind {
    pub const GLYPH: f32 = 0.0;
    pub const EMOJI: f32 = 1.0;
    pub const SOLID: f32 = 2.0;
    pub const CURL: f32 = 3.0;
    pub const DOT: f32 = 4.0;
    pub const QUAD: f32 = 6.0;
    pub const BAR: f32 = 7.0;
}

pub const NO_CLIP: [f32; 4] = [-1e6, -1e6, 1e6, 1e6];

/// See `sprite.wgsl` for the meaning of each field.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub struct Sprite {
    pub a: [f32; 4],
    pub b: [f32; 4],
    pub color: [f32; 4],
    pub misc: [f32; 4],
    pub clip: [f32; 4],
}

impl Sprite {
    pub fn new(kind: f32, rect: [f32; 4], color: [f32; 4]) -> Self {
        Self {
            a: rect,
            b: [0.0; 4],
            color,
            misc: [kind, 0.0, 0.0, 0.0],
            clip: NO_CLIP,
        }
    }
    pub fn centered(kind: f32, at: [f32; 2], size: [f32; 2], color: [f32; 4]) -> Self {
        Self::new(
            kind,
            [
                at[0] - size[0] / 2.0,
                at[1] - size[1] / 2.0,
                size[0],
                size[1],
            ],
            color,
        )
    }
    pub fn glow(mut self, e: f32) -> Self {
        self.misc[1] = e;
        self
    }
    pub fn rot(mut self, r: f32) -> Self {
        self.misc[2] = r;
        self
    }
    pub fn param(mut self, p: f32) -> Self {
        self.misc[3] = p;
        self
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug, Default)]
pub struct Globals {
    pub res: [f32; 4],
    pub fx: [f32; 4],
    pub post: [f32; 4],
    pub bg: [f32; 4],
    pub accent: [f32; 4],
    pub opts: [f32; 4],
    pub waves: [[f32; 4]; 8],
}

/// Where the next frame goes: the window, or the off-screen picture.
pub struct Target(Option<SurfaceTexture>);

struct Targets {
    scene: TextureView,
    mips: Vec<TextureView>,
    /// Bind groups sampling the scene, then each mip.
    reads: Vec<BindGroup>,
    composite: BindGroup,
}

pub struct Gfx {
    device: Device,
    queue: Queue,
    surface: Option<(Surface<'static>, SurfaceConfiguration)>,
    shot: Option<Texture>,
    layout: BindGroupLayout,
    sampler: Sampler,
    globals: Buffer,
    sprites: Buffer,
    atlas: Texture,
    atlas_bind: BindGroup,
    bg: RenderPipeline,
    sprite: RenderPipeline,
    prefilter: RenderPipeline,
    down: RenderPipeline,
    up: RenderPipeline,
    composite: RenderPipeline,
    targets: Targets,
    encode_srgb: bool,
    pub size: [u32; 2],
}

fn is_srgb(f: TextureFormat) -> bool {
    f.remove_srgb_suffix() != f
}

fn texture(
    device: &Device,
    [w, h]: [u32; 2],
    format: TextureFormat,
    usage: TextureUsages,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: w.max(1),
            height: h.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn sprite_buffer(device: &Device, n: usize) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("sprites"),
        size: (n * size_of::<Sprite>()) as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Gfx {
    /// Renders to `window`, or off-screen when there is none.
    pub fn new(window: Option<Arc<Window>>, size: [u32; 2]) -> Result<Self> {
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle());
        let surface = window.map(|w| instance.create_surface(w)).transpose()?;
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            compatible_surface: surface.as_ref(),
            ..Default::default()
        }))
        .context("no usable GPU")?;
        let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            required_limits: Limits::downlevel_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))?;

        let surface = match surface {
            None => None,
            Some(s) => {
                let caps = s.get_capabilities(&adapter);
                let mut cfg = s
                    .get_default_config(&adapter, size[0].max(1), size[1].max(1))
                    .ok_or_else(|| anyhow!("the GPU cannot present to this window"))?;
                if let Some(f) = caps.formats.iter().find(|f| is_srgb(**f)) {
                    cfg.format = *f;
                }
                cfg.present_mode = PresentMode::AutoVsync;
                cfg.desired_maximum_frame_latency = 1;
                s.configure(&device, &cfg);
                Some((s, cfg))
            }
        };
        let format = surface
            .as_ref()
            .map_or(TextureFormat::Rgba8UnormSrgb, |s| s.1.format);

        let tex_entry = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                tex_entry(2),
                tex_entry(3),
            ],
        });
        let pipe_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = |src: &str| {
            device.create_shader_module(ShaderModuleDescriptor {
                label: None,
                source: ShaderSource::Wgsl(
                    format!("{}\n{src}", include_str!("shaders/common.wgsl")).into(),
                ),
            })
        };
        let attrs = vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4];
        let pipeline = |m: &ShaderModule, vs: &str, fs: &str, format, blend| {
            let instances = [Some(VertexBufferLayout {
                array_stride: size_of::<Sprite>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &attrs,
            })];
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&pipe_layout),
                vertex: VertexState {
                    module: m,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: if vs == "vs_sprite" { &instances } else { &[] },
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: m,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend,
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let add = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let additive = BlendState {
            color: add,
            alpha: add,
        };
        let bg_m = module(include_str!("shaders/background.wgsl"));
        let sp_m = module(include_str!("shaders/sprite.wgsl"));
        let po_m = module(include_str!("shaders/post.wgsl"));

        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let globals = device.create_buffer(&BufferDescriptor {
            label: Some("globals"),
            size: size_of::<Globals>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let atlas = texture(
            &device,
            [ATLAS; 2],
            TextureFormat::Rgba8Unorm,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        );
        let view = atlas.create_view(&Default::default());
        let atlas_bind = bind(&device, &layout, &globals, &sampler, &view, &view);
        let targets = Self::targets(&device, &layout, &globals, &sampler, size);
        Ok(Self {
            bg: pipeline(&bg_m, "vs_full", "fs_bg", HDR, None),
            sprite: pipeline(
                &sp_m,
                "vs_sprite",
                "fs_sprite",
                HDR,
                Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            ),
            prefilter: pipeline(&po_m, "vs_full", "fs_prefilter", HDR, None),
            down: pipeline(&po_m, "vs_full", "fs_down", HDR, None),
            up: pipeline(&po_m, "vs_full", "fs_up", HDR, Some(additive)),
            composite: pipeline(&po_m, "vs_full", "fs_composite", format, None),
            shot: surface.is_none().then(|| {
                texture(
                    &device,
                    size,
                    format,
                    TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                )
            }),
            sprites: sprite_buffer(&device, 1 << 15),
            encode_srgb: !is_srgb(format),
            device,
            queue,
            surface,
            layout,
            sampler,
            globals,
            atlas,
            atlas_bind,
            targets,
            size,
        })
    }

    fn targets(
        device: &Device,
        layout: &BindGroupLayout,
        globals: &Buffer,
        sampler: &Sampler,
        [w, h]: [u32; 2],
    ) -> Targets {
        let make = |size| {
            texture(
                device,
                size,
                HDR,
                TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            )
            .create_view(&Default::default())
        };
        let scene = make([w, h]);
        let mips: Vec<_> = (1..=MIPS).map(|i| make([w >> i, h >> i])).collect();
        let reads = std::iter::once(&scene)
            .chain(&mips)
            .map(|v| bind(device, layout, globals, sampler, v, v))
            .collect();
        let composite = bind(device, layout, globals, sampler, &scene, &mips[0]);
        Targets {
            scene,
            mips,
            reads,
            composite,
        }
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        if size == self.size || size[0] == 0 || size[1] == 0 {
            return;
        }
        self.size = size;
        if let Some((s, cfg)) = &mut self.surface {
            (cfg.width, cfg.height) = (size[0], size[1]);
            s.configure(&self.device, cfg);
        }
        self.targets = Self::targets(
            &self.device,
            &self.layout,
            &self.globals,
            &self.sampler,
            size,
        );
    }

    /// Waits for the display to take another frame. `None` means there is nothing to draw to
    /// right now. Do this before building the frame, so that it shows the latest state.
    pub fn acquire(&mut self) -> Option<Target> {
        let Some((s, cfg)) = &self.surface else {
            return Some(Target(None));
        };
        match s.get_current_texture() {
            CurrentSurfaceTexture::Success(t) | CurrentSurfaceTexture::Suboptimal(t) => {
                Some(Target(Some(t)))
            }
            CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                s.configure(&self.device, cfg);
                None
            }
            _ => None,
        }
    }

    /// `before_present` runs only if a frame is actually shown.
    pub fn draw(
        &mut self,
        Target(frame): Target,
        mut globals: Globals,
        sprites: &[Sprite],
        uploads: Vec<Upload>,
        before_present: impl FnOnce(),
    ) {
        for u in uploads {
            self.queue.write_texture(
                TexelCopyTextureInfo {
                    texture: &self.atlas,
                    mip_level: 0,
                    origin: Origin3d {
                        x: u.x,
                        y: u.y,
                        z: 0,
                    },
                    aspect: TextureAspect::All,
                },
                &u.rgba,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(u.w * 4),
                    rows_per_image: None,
                },
                Extent3d {
                    width: u.w,
                    height: u.h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let target = frame
            .as_ref()
            .map(|f| &f.texture)
            .or(self.shot.as_ref())
            .unwrap();
        let out = target.create_view(&Default::default());

        if self.encode_srgb {
            globals.bg[3] = 1.0;
        }
        self.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
        let bytes: &[u8] = bytemuck::cast_slice(sprites);
        if bytes.len() as u64 > self.sprites.size() {
            self.sprites = sprite_buffer(&self.device, sprites.len().next_power_of_two());
        }
        self.queue.write_buffer(&self.sprites, 0, bytes);

        let mut enc = self.device.create_command_encoder(&Default::default());
        let t = &self.targets;
        {
            let mut p = pass(&mut enc, &t.scene, false);
            p.set_bind_group(0, &self.atlas_bind, &[]);
            p.set_pipeline(&self.bg);
            p.draw(0..3, 0..1);
            p.set_pipeline(&self.sprite);
            p.set_vertex_buffer(0, self.sprites.slice(..));
            p.draw(0..6, 0..sprites.len() as u32);
        }
        let mut full = |target: &TextureView, pipe: &RenderPipeline, read: &BindGroup, keep| {
            let mut p = pass(&mut enc, target, keep);
            p.set_pipeline(pipe);
            p.set_bind_group(0, read, &[]);
            p.draw(0..3, 0..1);
        };
        for i in 0..MIPS {
            full(
                &t.mips[i],
                if i == 0 { &self.prefilter } else { &self.down },
                &t.reads[i],
                false,
            );
        }
        for i in (1..MIPS).rev() {
            full(&t.mips[i - 1], &self.up, &t.reads[i + 1], true);
        }
        full(&out, &self.composite, &t.composite, false);
        self.queue.submit([enc.finish()]);
        if let Some(f) = frame {
            before_present();
            self.queue.present(f);
        }
    }

    /// Writes the last off-screen frame as PNG.
    pub fn save_png(&self, path: &str) -> Result<()> {
        let tex = self.shot.as_ref().context("not rendering off-screen")?;
        let [w, h] = self.size;
        let stride = (w * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buf = self.device.create_buffer(&BufferDescriptor {
            label: None,
            size: (stride * h) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buf,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            tex.size(),
        );
        self.queue.submit([enc.finish()]);
        buf.map_async(MapMode::Read, .., |r| r.expect("map screenshot buffer"));
        self.device.poll(PollType::wait_indefinitely())?;
        let data = buf.get_mapped_range(..)?;
        let rows: Vec<u8> = data
            .chunks(stride as usize)
            .flat_map(|r| &r[..w as usize * 4])
            .copied()
            .collect();
        let mut png = png::Encoder::new(std::fs::File::create(path)?, w, h);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()?.write_image_data(&rows)?;
        Ok(())
    }
}

fn bind(
    device: &Device,
    layout: &BindGroupLayout,
    globals: &Buffer,
    sampler: &Sampler,
    a: &TextureView,
    b: &TextureView,
) -> BindGroup {
    let e = |binding, resource| BindGroupEntry { binding, resource };
    device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout,
        entries: &[
            e(0, globals.as_entire_binding()),
            e(1, BindingResource::Sampler(sampler)),
            e(2, BindingResource::TextureView(a)),
            e(3, BindingResource::TextureView(b)),
        ],
    })
}

fn pass<'a>(enc: &'a mut CommandEncoder, view: &TextureView, keep: bool) -> RenderPass<'a> {
    enc.begin_render_pass(&RenderPassDescriptor {
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: if keep {
                    LoadOp::Load
                } else {
                    LoadOp::Clear(Color::BLACK)
                },
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}
