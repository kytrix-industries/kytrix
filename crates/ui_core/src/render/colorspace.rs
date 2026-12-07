#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresentedColorSpace {
    SrgbRec709,
}

pub(crate) const PRESENTED_COLOR_SPACE: PresentedColorSpace = PresentedColorSpace::SrgbRec709;

#[cfg(windows)]
#[must_use]
pub(crate) fn dxgi_color_space() -> windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_TYPE {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;

    match PRESENTED_COLOR_SPACE {
        PresentedColorSpace::SrgbRec709 => DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
    }
}

#[cfg(windows)]
#[must_use]
pub(crate) fn support_allows_present(support: u32) -> bool {
    use windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT;

    support & (DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT.0 as u32) != 0
}

#[cfg(target_os = "linux")]
#[must_use]
pub(crate) fn vulkan_color_space() -> ash::vk::ColorSpaceKHR {
    match PRESENTED_COLOR_SPACE {
        PresentedColorSpace::SrgbRec709 => ash::vk::ColorSpaceKHR::SRGB_NONLINEAR,
    }
}

#[cfg(target_os = "linux")]
#[must_use]
pub(crate) fn accepts_color_space(color_space: ash::vk::ColorSpaceKHR) -> bool {
    color_space == vulkan_color_space()
}

#[cfg(target_os = "macos")]
#[must_use]
pub(crate) fn layer_uses_srgb() -> bool {
    matches!(PRESENTED_COLOR_SPACE, PresentedColorSpace::SrgbRec709)
}

#[cfg(test)]
mod tests {
    use super::{PRESENTED_COLOR_SPACE, PresentedColorSpace};

    #[test]
    fn the_presented_color_space_is_explicit_srgb_rec709() {
        assert_eq!(PRESENTED_COLOR_SPACE, PresentedColorSpace::SrgbRec709);
    }

    #[cfg(windows)]
    #[test]
    fn windows_maps_to_rgb_full_g22_none_p709() {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;

        assert_eq!(
            super::dxgi_color_space(),
            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
        );
        assert!(super::support_allows_present(0x1));
        assert!(!super::support_allows_present(0x0));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_requires_srgb_nonlinear() {
        use ash::vk;

        assert_eq!(
            super::vulkan_color_space(),
            vk::ColorSpaceKHR::SRGB_NONLINEAR
        );
        assert!(super::accepts_color_space(
            vk::ColorSpaceKHR::SRGB_NONLINEAR
        ));
        assert!(!super::accepts_color_space(
            vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_layer_declares_srgb() {
        assert!(super::layer_uses_srgb());
    }
}
