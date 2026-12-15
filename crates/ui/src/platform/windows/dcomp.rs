use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::DirectComposition::{
            DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, DCOMPOSITION_BORDER_MODE_HARD,
            DCompositionBoostCompositorClock, DCompositionCreateDevice2, IDCompositionDevice,
            IDCompositionTarget, IDCompositionVisual,
        },
    },
    core::IUnknown,
};

use crate::{error::RenderError, render::capacity::surface_err};

pub(crate) struct Win32DCompPresenter {
    device: IDCompositionDevice,
    target: IDCompositionTarget,
    visual: IDCompositionVisual,
}

unsafe impl Send for Win32DCompPresenter {}
unsafe impl Sync for Win32DCompPresenter {}

impl Win32DCompPresenter {
    pub(crate) fn new(hwnd: HWND) -> Result<Self, RenderError> {
        Self::new_with(
            &mut || unsafe { DCompositionCreateDevice2(None::<&IUnknown>) }.map_err(surface_err),
            &mut |dev| unsafe { dev.CreateTargetForHwnd(hwnd, false) }.map_err(surface_err),
            &mut |dev| unsafe { dev.CreateVisual() }.map_err(surface_err),
            &mut |vis, tgt| unsafe {
                let _ = vis.SetBitmapInterpolationMode(
                    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                );
                let _ = vis.SetBorderMode(DCOMPOSITION_BORDER_MODE_HARD);
                tgt.SetRoot(vis).map_err(surface_err)
            },
        )
    }

    pub(crate) fn new_with(
        create_device: &mut dyn FnMut() -> Result<IDCompositionDevice, RenderError>,
        create_target: &mut dyn FnMut(
            &IDCompositionDevice,
        ) -> Result<IDCompositionTarget, RenderError>,
        create_visual: &mut dyn FnMut(
            &IDCompositionDevice,
        ) -> Result<IDCompositionVisual, RenderError>,
        configure: &mut dyn FnMut(
            &IDCompositionVisual,
            &IDCompositionTarget,
        ) -> Result<(), RenderError>,
    ) -> Result<Self, RenderError> {
        let device = create_device()?;
        let target = create_target(&device)?;
        let visual = create_visual(&device)?;
        configure(&visual, &target)?;
        Ok(Self {
            device,
            target,
            visual,
        })
    }

    pub(crate) fn set_content(&self, content: &IUnknown) -> Result<(), RenderError> {
        self.set_content_with(&mut || {
            unsafe { self.visual.SetContent(content) }.map_err(surface_err)
        })
    }

    pub(crate) fn set_content_with(
        &self,
        f: &mut dyn FnMut() -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        f()
    }

    pub(crate) fn commit(&self) {
        let _ = unsafe { self.device.Commit() };
    }
}

impl Drop for Win32DCompPresenter {
    fn drop(&mut self) {
        unsafe {
            let _ = self.visual.SetContent(None::<&IUnknown>);
            let _ = self.target.SetRoot(None::<&IDCompositionVisual>);
            let _ = self.device.Commit();
        }
    }
}

pub(crate) fn set_compositor_clock_boost(enable: bool) {
    unsafe {
        let _ = DCompositionBoostCompositorClock(enable);
    }
}
