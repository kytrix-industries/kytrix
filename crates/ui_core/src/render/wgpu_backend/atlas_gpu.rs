use crate::text::{AtlasDirtyRect, AtlasKind, GlyphAtlas};

pub struct GpuAtlasPage {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub size: u32,
    pub kind: AtlasKind,
}

pub struct GpuAtlasPool {
    pages: Vec<GpuAtlasPage>,
    sampler: wgpu::Sampler,
    bind_group_layout: wgpu::BindGroupLayout,
    fallback_bind_group: wgpu::BindGroup,
}

impl GpuAtlasPool {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ui_core_atlas_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui_core_atlas_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let fallback_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui_core_atlas_fallback"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &fallback_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[0, 0, 0, 0],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let fallback_view = fallback_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let fallback_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui_core_atlas_fallback_bg"),
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&fallback_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self {
            pages: Vec::with_capacity(4),
            sampler,
            bind_group_layout,
            fallback_bind_group,
        }
    }

    pub fn bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.bind_group_layout
    }

    pub fn bind_group_for(&self, page: u16) -> &wgpu::BindGroup {
        self.pages
            .get(page as usize)
            .map_or(&self.fallback_bind_group, |p| &p.bind_group)
    }

    pub fn sync_from_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        atlas: &mut GlyphAtlas,
    ) -> u64 {
        let mut uploaded_bytes = 0u64;
        let needed_pages = atlas.page_count();
        let page_size = atlas.page_size() as u32;
        while self.pages.len() < needed_pages {
            let idx = self.pages.len() as u16;
            let kind = atlas.page_kind(idx).unwrap_or(AtlasKind::Mask);
            let page = self.create_page(device, page_size, kind);
            if let Some((sz, pixels)) = atlas.page_pixels(idx) {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &page.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(sz as u32 * 4),
                        rows_per_image: Some(sz as u32),
                    },
                    wgpu::Extent3d {
                        width: sz as u32,
                        height: sz as u32,
                        depth_or_array_layers: 1,
                    },
                );
                uploaded_bytes += pixels.len() as u64;
            }
            self.pages.push(page);
        }

        let dirty = atlas.drain_dirty_uploads();
        for rect in dirty {
            uploaded_bytes += self.upload_subrect(queue, &rect);
        }
        uploaded_bytes
    }

    fn upload_subrect(&self, queue: &wgpu::Queue, rect: &AtlasDirtyRect) -> u64 {
        let Some(page) = self.pages.get(rect.page as usize) else {
            return 0;
        };
        if rect.width == 0 || rect.height == 0 {
            return 0;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &page.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect.x as u32,
                    y: rect.y as u32,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &rect.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(rect.width as u32 * 4),
                rows_per_image: Some(rect.height as u32),
            },
            wgpu::Extent3d {
                width: rect.width as u32,
                height: rect.height as u32,
                depth_or_array_layers: 1,
            },
        );
        rect.pixels.len() as u64
    }

    fn create_page(&self, device: &wgpu::Device, size: u32, kind: AtlasKind) -> GpuAtlasPage {
        let format = match kind {
            AtlasKind::Mask => wgpu::TextureFormat::Rgba8Unorm,
            AtlasKind::Color => wgpu::TextureFormat::Rgba8UnormSrgb,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui_core_atlas_page"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui_core_atlas_page_bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        GpuAtlasPage {
            texture,
            view,
            bind_group,
            size,
            kind,
        }
    }
}
