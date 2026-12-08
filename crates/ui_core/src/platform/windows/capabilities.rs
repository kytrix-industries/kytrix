use std::{fmt, mem::size_of, sync::OnceLock};

use smol_str::{SmolStr, format_smolstr};
use windows::{
    Win32::{
        Foundation::FreeLibrary,
        System::{
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            SystemInformation::OSVERSIONINFOW,
        },
    },
    core::{PCSTR, PCWSTR, s, w},
};

use crate::error::EngineError;

type RtlGetVersionFn = unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32;

static RTL_GET_VERSION: OnceLock<Option<RtlGetVersionFn>> = OnceLock::new();

fn rtl_get_version() -> Option<RtlGetVersionFn> {
    *RTL_GET_VERSION.get_or_init(|| {
        let module = unsafe { LoadLibraryW(w!("ntdll.dll")) }.ok()?;
        let proc = unsafe { GetProcAddress(module, s!("RtlGetVersion")) };
        proc.map(|proc| unsafe { std::mem::transmute::<_, RtlGetVersionFn>(proc) })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct OsVersion {
    major: u32,
    minor: u32,
    build: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WindowsRelease {
    Windows11,
    Unsupported,
}

impl fmt::Display for WindowsRelease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Windows11 => "Windows 11",
            Self::Unsupported => "unsupported Windows release",
        })
    }
}

impl OsVersion {
    #[must_use]
    pub(crate) const fn release(self) -> WindowsRelease {
        if self.major >= 10 && self.build >= 22_000 {
            WindowsRelease::Windows11
        } else {
            WindowsRelease::Unsupported
        }
    }
}

impl fmt::Display for OsVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}.{}.{} ({})",
            self.major,
            self.minor,
            self.build,
            self.release()
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Capability {
    D3d12,
    DirectComposition,
}

impl Capability {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::D3d12 => "D3D12",
            Self::DirectComposition => "DirectComposition",
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{capability} is unavailable: {detail}")]
pub(crate) struct CapabilityIssue {
    capability: Capability,
    detail: SmolStr,
}

impl CapabilityIssue {
    pub(crate) fn new(capability: Capability, detail: impl Into<SmolStr>) -> Self {
        Self {
            capability,
            detail: detail.into(),
        }
    }

    #[must_use]
    pub(crate) fn engine_error(&self, os: OsVersion) -> EngineError {
        match self.capability {
            Capability::D3d12 => EngineError::UnsupportedGpu {
                os: "windows",
                required: "D3D12",
                actual: format_smolstr!("{} on {os}", self.detail),
            },
            Capability::DirectComposition => EngineError::Composition {
                detail: format_smolstr!("{} on {os}", self.detail),
            },
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CapabilityReport {
    os: OsVersion,
    d3d12: Result<(), CapabilityIssue>,
    dcomp: Result<(), CapabilityIssue>,
}

impl CapabilityReport {
    #[must_use]
    pub(crate) fn summary(&self) -> SmolStr {
        format_smolstr!(
            "windows {os}; D3D12 {d3d12}; DirectComposition {dcomp}",
            os = self.os,
            d3d12 = capability_status(self.d3d12.as_ref().copied()),
            dcomp = capability_status(self.dcomp.as_ref().copied())
        )
    }

    pub(crate) fn log(&self) {
        eprintln!("kytrix: {}", self.summary());
    }

    pub(crate) fn startup_error(&self) -> Option<EngineError> {
        if self.os.release() == WindowsRelease::Unsupported {
            return Some(EngineError::UnsupportedGpu {
                os: "windows",
                required: "Windows 11 (build 22000+)",
                actual: format_smolstr!("{os}", os = self.os),
            });
        }
        self.d3d12
            .as_ref()
            .err()
            .or(self.dcomp.as_ref().err())
            .map(|issue| issue.engine_error(self.os))
    }
}

fn capability_status(result: Result<(), &CapabilityIssue>) -> SmolStr {
    match result {
        Ok(()) => SmolStr::new_static("available"),
        Err(issue) => format_smolstr!("missing ({issue})"),
    }
}

#[must_use]
pub(crate) fn os_version() -> OsVersion {
    let Some(rtl_get_version) = rtl_get_version() else {
        return OsVersion {
            major: 0,
            minor: 0,
            build: 0,
        };
    };
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..OSVERSIONINFOW::default()
    };
    if unsafe { rtl_get_version(&mut info) } == 0 {
        OsVersion {
            major: info.dwMajorVersion,
            minor: info.dwMinorVersion,
            build: info.dwBuildNumber,
        }
    } else {
        OsVersion {
            major: 0,
            minor: 0,
            build: 0,
        }
    }
}

#[must_use]
pub(crate) fn snap_layouts_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| os_version().release() == WindowsRelease::Windows11)
}

fn module_export_available(module: PCWSTR, export: PCSTR) -> bool {
    let Ok(handle) = (unsafe { LoadLibraryW(module) }) else {
        return false;
    };
    let available = unsafe { GetProcAddress(handle, export) }.is_some();
    let _ = unsafe { FreeLibrary(handle) };
    available
}

fn probe_d3d12() -> Result<(), CapabilityIssue> {
    if module_export_available(w!("d3d12.dll"), s!("D3D12CreateDevice")) {
        Ok(())
    } else {
        Err(CapabilityIssue::new(
            Capability::D3d12,
            "d3d12.dll does not export D3D12CreateDevice",
        ))
    }
}

fn probe_dcomp() -> Result<(), CapabilityIssue> {
    if module_export_available(w!("dcomp.dll"), s!("DCompositionCreateDevice2")) {
        Ok(())
    } else {
        Err(CapabilityIssue::new(
            Capability::DirectComposition,
            "dcomp.dll does not export DCompositionCreateDevice2",
        ))
    }
}

#[must_use]
pub(crate) fn detect() -> CapabilityReport {
    CapabilityReport {
        os: os_version(),
        d3d12: probe_d3d12(),
        dcomp: probe_dcomp(),
    }
}

#[must_use]
pub(crate) fn enrich(error: EngineError, report: &CapabilityReport) -> EngineError {
    let summary = report.summary();
    match error {
        EngineError::AppInit { detail } => EngineError::AppInit {
            detail: format_smolstr!("{detail}; {summary}"),
        },
        EngineError::UnsupportedGpu {
            os,
            required,
            actual,
        } => EngineError::UnsupportedGpu {
            os,
            required,
            actual: format_smolstr!("{actual}; {summary}"),
        },
        EngineError::Composition { detail } => EngineError::Composition {
            detail: format_smolstr!("{detail}; {summary}"),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(major: u32, minor: u32, build: u32) -> OsVersion {
        OsVersion {
            major,
            minor,
            build,
        }
    }

    #[test]
    fn windows_11_builds_are_the_only_supported_release() {
        for build in [22_000, 22_621, 26_100, 26_300] {
            let version = os(10, 0, build);
            assert_eq!(version.release(), WindowsRelease::Windows11, "{version}");
        }
        for build in [19_044, 19_045, 21_999] {
            let version = os(10, 0, build);
            assert_eq!(
                version.release(),
                WindowsRelease::Unsupported,
                "Windows 10 与早期 Windows 11 必须在分类里明确不支持：{version}"
            );
        }
        assert_eq!(os(6, 1, 7_600).release(), WindowsRelease::Unsupported);
    }

    #[test]
    fn unsupported_releases_carry_a_typed_startup_diagnostic() {
        let report = CapabilityReport {
            os: os(10, 0, 19_045),
            d3d12: Ok(()),
            dcomp: Ok(()),
        };
        let error = report.startup_error().expect("Win10 必须先给类型化诊断");
        let EngineError::UnsupportedGpu {
            os: reported_os,
            required,
            actual,
        } = &error
        else {
            panic!("unsupported release must map to UnsupportedGpu, got {error:?}");
        };
        assert_eq!(*reported_os, "windows");
        assert_eq!(*required, "Windows 11 (build 22000+)");
        assert!(actual.contains("unsupported Windows release"), "{actual}");
        assert!(report.summary().contains("unsupported Windows release"));

        let supported = CapabilityReport {
            os: os(10, 0, 22_621),
            d3d12: Ok(()),
            dcomp: Ok(()),
        };
        assert!(supported.startup_error().is_none());
    }

    #[test]
    fn snap_layouts_are_available_on_windows_11() {
        assert_eq!(
            snap_layouts_available(),
            os_version().release() == WindowsRelease::Windows11
        );
    }

    #[test]
    fn the_os_version_info_layout_is_the_rtl_contract() {
        assert_eq!(
            std::mem::size_of::<windows::Win32::System::SystemInformation::OSVERSIONINFOW>(),
            276
        );
    }

    #[test]
    fn the_host_runs_windows_11_build_22000_or_later() {
        let version = os_version();
        assert_eq!(version.major, 10, "RtlGetVersion major mapping: {version}");
        assert_eq!(version.minor, 0, "RtlGetVersion minor mapping: {version}");
        assert!(
            version.build >= 22_000,
            "the test host must be Windows 11 build 22000+: {version}"
        );
        assert_eq!(version.release(), WindowsRelease::Windows11, "{version}");
    }

    #[test]
    fn capability_probes_name_their_result() {
        let report = detect();
        let summary = report.summary();
        assert!(summary.contains("D3D12"), "{summary}");
        assert!(summary.contains("DirectComposition"), "{summary}");
        assert!(summary.contains(&report.os.build.to_string()), "{summary}");
        report.log();
    }

    #[test]
    fn missing_capabilities_map_to_typed_engine_errors() {
        let windows_10 = os(10, 0, 19_045);
        let d3d12 = CapabilityIssue::new(Capability::D3d12, "no adapter supports FL 12_0");
        let error = d3d12.engine_error(windows_10);
        let EngineError::UnsupportedGpu { actual, os, .. } = &error else {
            panic!("D3D12 must map to UnsupportedGpu, got {error:?}");
        };
        assert_eq!(*os, "windows");
        assert!(actual.contains("no adapter supports FL 12_0"), "{actual}");
        assert!(actual.contains("10.0.19045"), "{actual}");
        assert_eq!(error.domain(), crate::error::ErrorDomain::Platform);
        assert!(!error.recoverable());

        let dcomp = CapabilityIssue::new(Capability::DirectComposition, "dcomp.dll missing");
        let error = dcomp.engine_error(windows_10);
        let EngineError::Composition { detail } = &error else {
            panic!("DComp must map to Composition, got {error:?}");
        };
        assert!(detail.contains("dcomp.dll missing"), "{detail}");
        assert!(detail.contains("10.0.19045"), "{detail}");
    }

    #[test]
    fn enrichment_keeps_the_original_error_and_appends_the_report() {
        let report = CapabilityReport {
            os: os(10, 0, 19_045),
            d3d12: Ok(()),
            dcomp: Err(CapabilityIssue::new(
                Capability::DirectComposition,
                "dcomp.dll missing",
            )),
        };
        let enriched = enrich(
            EngineError::AppInit {
                detail: SmolStr::new_static("window creation failed"),
            },
            &report,
        );
        let EngineError::AppInit { detail } = &enriched else {
            panic!("AppInit must stay AppInit, got {enriched:?}");
        };
        assert!(detail.contains("window creation failed"), "{detail}");
        assert!(detail.contains("10.0.19045"), "{detail}");
        assert!(detail.contains("D3D12 available"), "{detail}");
        assert!(detail.contains("DirectComposition missing"), "{detail}");

        let untouched = enrich(
            EngineError::StaleNode {
                node: crate::node::id::NodeId::for_test(1, 1),
            },
            &report,
        );
        assert!(matches!(untouched, EngineError::StaleNode { .. }));
    }

    #[test]
    fn startup_errors_are_reported_only_for_missing_capabilities() {
        let report = CapabilityReport {
            os: os(10, 0, 22_621),
            d3d12: Ok(()),
            dcomp: Ok(()),
        };
        assert!(report.startup_error().is_none());

        let report = CapabilityReport {
            os: os(10, 0, 22_621),
            d3d12: Err(CapabilityIssue::new(Capability::D3d12, "no d3d12")),
            dcomp: Ok(()),
        };
        let error = report.startup_error().expect("missing D3D12 fails startup");
        assert!(matches!(error, EngineError::UnsupportedGpu { .. }));
    }

    #[test]
    fn the_module_probe_rejects_unknown_modules_and_exports() {
        assert!(!module_export_available(
            w!("kytrix-no-such-module.dll"),
            s!("NoSuchExport")
        ));
        assert!(!module_export_available(
            w!("ntdll.dll"),
            s!("NoSuchExport")
        ));
    }
}
