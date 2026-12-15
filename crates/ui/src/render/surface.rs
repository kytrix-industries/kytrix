use wgpu::{
    CurrentSurfaceTexture, Device, Queue, Surface, SurfaceConfiguration, Texture, TextureFormat,
    TextureUsages,
};

use crate::{
    error::RenderError,
    render::capacity::{SURFACE_CAPACITY_QUANTUM, quantize_surface_capacity, should_trim_capacity},
};

pub(crate) enum AcquiredFrame {
    Surface(wgpu::SurfaceTexture),
    #[cfg(test)]
    Texture(Texture),
}

impl AcquiredFrame {
    pub(crate) fn texture(&self) -> &Texture {
        match self {
            Self::Surface(st) => &st.texture,
            #[cfg(test)]
            Self::Texture(t) => t,
        }
    }
}

pub(crate) enum SurfaceAcquire {
    Ready(AcquiredFrame),
    Skip,
    Recoverable { lost: bool },
    Fatal(String),
}

pub(crate) trait RenderSurface {
    fn dimensions(&self) -> (u32, u32);
    #[cfg(test)]
    fn capacity_dimensions(&self) -> (u32, u32) {
        self.dimensions()
    }
    fn usage(&self) -> TextureUsages;
    fn format(&self) -> TextureFormat;
    fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        let (w, h) = (width.max(1), height.max(1));
        self.dimensions() != (w, h)
    }
    fn resize(&mut self, device: &Device, width: u32, height: u32);
    fn trim_capacity(&mut self, _device: &Device) -> bool {
        false
    }
    fn reconfigure(&mut self, device: &Device);
    fn acquire(&mut self) -> SurfaceAcquire;
    fn present(&mut self, queue: &Queue, frame: AcquiredFrame);
}

pub(crate) struct WgpuSurface {
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    active_size: (u32, u32),
    pooled_max_dim: Option<u32>,
}

impl WgpuSurface {
    pub(crate) fn new(surface: Surface<'static>, config: SurfaceConfiguration) -> Self {
        let active_size = (config.width.max(1), config.height.max(1));
        Self {
            surface,
            config,
            active_size,
            pooled_max_dim: None,
        }
    }
}

impl RenderSurface for WgpuSurface {
    fn dimensions(&self) -> (u32, u32) {
        self.active_size
    }
    #[cfg(test)]
    fn capacity_dimensions(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }
    fn usage(&self) -> TextureUsages {
        self.config.usage
    }
    fn format(&self) -> TextureFormat {
        self.config.format
    }
    fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        let (w, h) = (width.max(1), height.max(1));
        if let Some(max_dim) = self.pooled_max_dim {
            let next_active = (w.min(max_dim), h.min(max_dim));
            next_active.0 > self.config.width || next_active.1 > self.config.height
        } else {
            (self.config.width, self.config.height) != (w, h)
        }
    }
    fn resize(&mut self, device: &Device, width: u32, height: u32) {
        let (w, h) = (width.max(1), height.max(1));
        if let Some(max_dim) = self.pooled_max_dim {
            let next_active = (w.min(max_dim), h.min(max_dim));
            self.active_size = next_active;
            if next_active.0 > self.config.width || next_active.1 > self.config.height {
                let (cw, ch) = quantize_surface_capacity(
                    next_active,
                    (self.config.width, self.config.height),
                    max_dim,
                );
                (self.config.width, self.config.height) = (cw, ch);
                self.reconfigure(device);
            }
        } else {
            self.active_size = (w, h);
            if (self.config.width, self.config.height) != (w, h) {
                (self.config.width, self.config.height) = (w, h);
                self.reconfigure(device);
            }
        }
    }
    fn trim_capacity(&mut self, device: &Device) -> bool {
        let Some(max_dim) = self.pooled_max_dim else {
            return false;
        };
        let target = quantize_surface_capacity(self.active_size, self.active_size, max_dim);
        if should_trim_capacity(
            (self.config.width, self.config.height),
            target,
            SURFACE_CAPACITY_QUANTUM,
        ) {
            (self.config.width, self.config.height) = target;
            self.reconfigure(device);
            true
        } else {
            false
        }
    }
    fn reconfigure(&mut self, device: &Device) {
        self.surface.configure(device, &self.config);
    }
    fn acquire(&mut self) -> SurfaceAcquire {
        classify_surface_texture(self.surface.get_current_texture())
    }
    fn present(&mut self, queue: &Queue, frame: AcquiredFrame) {
        match frame {
            AcquiredFrame::Surface(st) => {
                queue.present(st);
            }
            #[cfg(test)]
            AcquiredFrame::Texture(_) => {}
        }
    }
}

pub(crate) fn classify_surface_texture(tex: CurrentSurfaceTexture) -> SurfaceAcquire {
    match tex {
        CurrentSurfaceTexture::Success(t) | CurrentSurfaceTexture::Suboptimal(t) => {
            SurfaceAcquire::Ready(AcquiredFrame::Surface(t))
        }
        CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => SurfaceAcquire::Skip,
        CurrentSurfaceTexture::Outdated => SurfaceAcquire::Recoverable { lost: false },
        CurrentSurfaceTexture::Lost => SurfaceAcquire::Recoverable { lost: true },
        other => SurfaceAcquire::Fatal(format!("{other:?}")),
    }
}

pub(crate) fn acquire_with_recovery(
    surface: &mut dyn RenderSurface,
    device: &Device,
) -> Result<Option<AcquiredFrame>, RenderError> {
    match surface.acquire() {
        SurfaceAcquire::Ready(frame) => Ok(Some(frame)),
        SurfaceAcquire::Skip => Ok(None),
        SurfaceAcquire::Recoverable { .. } => {
            surface.reconfigure(device);
            match surface.acquire() {
                SurfaceAcquire::Ready(frame) => Ok(Some(frame)),
                SurfaceAcquire::Skip | SurfaceAcquire::Recoverable { lost: false } => Ok(None),
                SurfaceAcquire::Recoverable { lost: true } => Err(RenderError::Surface(
                    "surface lost after reconfigure".into(),
                )),
                SurfaceAcquire::Fatal(msg) => Err(RenderError::Surface(msg.into())),
            }
        }
        SurfaceAcquire::Fatal(msg) => Err(RenderError::Surface(msg.into())),
    }
}
