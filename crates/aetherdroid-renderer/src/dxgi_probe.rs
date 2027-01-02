//! Strictly read-only Win32 DXGI adapter enumeration and fail-closed graphics backend recommendation.
//!
//! Safety invariant: This module ONLY enumerates DXGI adapters via `dxgi.dll`
//! (`CreateDXGIFactory1` -> `EnumAdapters1` -> `GetDesc1`) and releases every COM interface via
//! RAII `Drop` guards. It NEVER creates D3D11, D3D12, or Vulkan devices and NEVER calls
//! `CheckInterfaceSupport` (which can load user-mode display driver DLLs), keeping it 100% safe
//! to invoke while `driver_health_hold` is active or games are running.

use aetherdroid_core::GraphicsBackend;
use serde::{Deserialize, Serialize};

/// PCI vendor ID for Intel GPUs.
pub const PCI_VENDOR_INTEL: u32 = 0x8086;
/// PCI vendor ID for AMD/ATI GPUs.
pub const PCI_VENDOR_AMD: u32 = 0x1002;
/// PCI vendor ID for NVIDIA GPUs.
pub const PCI_VENDOR_NVIDIA: u32 = 0x10DE;
/// PCI vendor ID for Microsoft Basic Render Driver / WARP software adapters.
pub const PCI_VENDOR_MICROSOFT: u32 = 0x1414;

/// GPU hardware/software vendor classified from PCI vendor IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Intel,
    Amd,
    Nvidia,
    Software,
    Unknown,
}

impl GpuVendor {
    /// Classify a GPU vendor from its PCI vendor ID (`0x8086`, `0x1002`, `0x10DE`, `0x1414`).
    pub fn from_vendor_id(vendor_id: u32) -> Self {
        match vendor_id {
            PCI_VENDOR_INTEL => Self::Intel,
            PCI_VENDOR_AMD => Self::Amd,
            PCI_VENDOR_NVIDIA => Self::Nvidia,
            PCI_VENDOR_MICROSOFT => Self::Software,
            _ => Self::Unknown,
        }
    }
}

/// Read-only metadata describing a single DXGI display adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DxgiAdapterInfo {
    pub name: String,
    pub vendor: GpuVendor,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram_mb: u64,
    pub shared_system_mem_mb: u64,
    pub is_software: bool,
    pub supports_dxgi_shared_texture: bool,
}

/// Policy-checked graphics backend selection result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendRecommendation {
    pub backend: GraphicsBackend,
    pub prefer_zero_copy_dxgi: bool,
    pub reason: String,
}

/// Enumerate DXGI adapters in strictly read-only mode without creating any GPU device.
///
/// On Windows, calls `CreateDXGIFactory1` -> `EnumAdapters1` -> `GetDesc1` from `dxgi.dll`
/// and releases every COM interface via RAII `Drop` wrappers.
/// On non-Windows platforms, returns an empty `Vec`.
pub fn enumerate_dxgi_adapters() -> Vec<DxgiAdapterInfo> {
    #[cfg(windows)]
    {
        win32_dxgi::enumerate_dxgi_adapters_impl()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Recommend a graphics backend from read-only DXGI adapter metadata and safety gates.
///
/// Fail-closed invariant: whenever `driver_hold_blocks_hw || force_software_qa` is true,
/// hardware GPU acceleration is NEVER recommended; this always returns
/// `GraphicsBackend::SwiftShader` with `prefer_zero_copy_dxgi = false`.
pub fn recommend_graphics_backend(
    adapters: &[DxgiAdapterInfo],
    requested: GraphicsBackend,
    driver_hold_blocks_hw: bool,
    force_software_qa: bool,
) -> BackendRecommendation {
    if driver_hold_blocks_hw || force_software_qa {
        let reason = match (driver_hold_blocks_hw, force_software_qa) {
            (true, true) => {
                "Hardware GPU blocked by active driver_health_hold and force_software_qa; failing closed to SwiftShader."
            }
            (true, false) => {
                "Hardware GPU blocked by active driver_health_hold; failing closed to SwiftShader."
            }
            (false, true) => {
                "Software QA mode forced (force_software_qa=true); failing closed to SwiftShader."
            }
            (false, false) => unreachable!(),
        };
        return BackendRecommendation {
            backend: GraphicsBackend::SwiftShader,
            prefer_zero_copy_dxgi: false,
            reason: reason.to_string(),
        };
    }

    if requested == GraphicsBackend::SwiftShader {
        return BackendRecommendation {
            backend: GraphicsBackend::SwiftShader,
            prefer_zero_copy_dxgi: false,
            reason: "SwiftShader software backend explicitly requested.".to_string(),
        };
    }

    let Some(hw) = select_primary_hardware_adapter(adapters) else {
        return BackendRecommendation {
            backend: GraphicsBackend::SwiftShader,
            prefer_zero_copy_dxgi: false,
            reason: "No hardware DXGI adapter available; failing closed to SwiftShader."
                .to_string(),
        };
    };

    match requested {
        GraphicsBackend::Auto => {
            let backend = match hw.vendor {
                GpuVendor::Nvidia | GpuVendor::Amd => GraphicsBackend::Vulkan,
                GpuVendor::Intel => {
                    if hw.dedicated_vram_mb >= 512 || hw.shared_system_mem_mb >= 2048 {
                        GraphicsBackend::Vulkan
                    } else {
                        GraphicsBackend::Direct3d11
                    }
                }
                GpuVendor::Unknown => GraphicsBackend::Direct3d11,
                GpuVendor::Software => GraphicsBackend::SwiftShader,
            };
            let prefer_zero_copy_dxgi =
                hw.supports_dxgi_shared_texture && backend != GraphicsBackend::SwiftShader;
            BackendRecommendation {
                backend,
                prefer_zero_copy_dxgi,
                reason: format!(
                    "Auto-selected {backend:?} for hardware DXGI adapter '{}' ({:?}, {} MB VRAM, {} MB shared).",
                    hw.name, hw.vendor, hw.dedicated_vram_mb, hw.shared_system_mem_mb
                ),
            }
        }
        GraphicsBackend::Vulkan | GraphicsBackend::Direct3d11 | GraphicsBackend::Angle => {
            BackendRecommendation {
                backend: requested,
                prefer_zero_copy_dxgi: hw.supports_dxgi_shared_texture,
                reason: format!(
                    "Using requested {requested:?} backend on hardware DXGI adapter '{}' ({:?}, {} MB VRAM).",
                    hw.name, hw.vendor, hw.dedicated_vram_mb
                ),
            }
        }
        GraphicsBackend::OpenGlEs => BackendRecommendation {
            backend: GraphicsBackend::OpenGlEs,
            prefer_zero_copy_dxgi: false,
            reason: format!(
                "Using requested OpenGlEs backend on hardware DXGI adapter '{}' ({:?}, {} MB VRAM); zero-copy DXGI disabled for OpenGL ES.",
                hw.name, hw.vendor, hw.dedicated_vram_mb
            ),
        },
        GraphicsBackend::SwiftShader => unreachable!("handled above"),
    }
}

fn select_primary_hardware_adapter(adapters: &[DxgiAdapterInfo]) -> Option<&DxgiAdapterInfo> {
    adapters
        .iter()
        .enumerate()
        .filter(|(_, a)| !a.is_software && a.vendor != GpuVendor::Software)
        .max_by_key(|(idx, a)| {
            let vendor_rank: u8 = match a.vendor {
                GpuVendor::Nvidia | GpuVendor::Amd => 2,
                GpuVendor::Intel => 1,
                GpuVendor::Unknown | GpuVendor::Software => 0,
            };
            (
                a.supports_dxgi_shared_texture,
                a.dedicated_vram_mb,
                vendor_rank,
                a.shared_system_mem_mb,
                std::cmp::Reverse(*idx),
            )
        })
        .map(|(_, a)| a)
}

#[cfg(windows)]
mod win32_dxgi {
    use super::{DxgiAdapterInfo, GpuVendor, PCI_VENDOR_MICROSOFT};
    use std::ffi::c_void;
    use std::mem::MaybeUninit;
    use std::ptr::NonNull;

    type HResult = i32;

    const DXGI_ERROR_NOT_FOUND: HResult = 0x887A_0002_u32 as i32;
    const DXGI_ADAPTER_FLAG_REMOTE: u32 = 1;
    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;
    const MAX_DXGI_ADAPTERS: u32 = 64;
    const BYTES_PER_MIB: u64 = 1024 * 1024;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // IID_IDXGIFactory1 = {770aae78-f26f-4dba-a829-253c83d1b387}
    const IID_IDXGI_FACTORY1: Guid = Guid {
        data1: 0x770a_ae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };

    #[repr(C)]
    struct Luid {
        low_part: u32,
        high_part: i32,
    }

    #[repr(C)]
    pub(super) struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: Luid,
        flags: u32,
    }

    #[repr(C)]
    struct IDXGIFactory1 {
        lp_vtbl: *const IDXGIFactory1Vtbl,
    }

    #[repr(C)]
    struct IDXGIFactory1Vtbl {
        // IUnknown (slots 0..=2)
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        release: unsafe extern "system" fn(this: *mut IDXGIFactory1) -> u32,
        // IDXGIObject (slots 3..=6)
        _set_private_data: *const c_void,
        _set_private_data_interface: *const c_void,
        _get_private_data: *const c_void,
        _get_parent: *const c_void,
        // IDXGIFactory (slots 7..=11)
        _enum_adapters: *const c_void,
        _make_window_association: *const c_void,
        _get_window_association: *const c_void,
        _create_swap_chain: *const c_void,
        _create_software_adapter: *const c_void,
        // IDXGIFactory1 (slots 12..=13)
        enum_adapters1: unsafe extern "system" fn(
            this: *mut IDXGIFactory1,
            adapter: u32,
            pp_adapter: *mut *mut IDXGIAdapter1,
        ) -> HResult,
        _is_current: *const c_void,
    }

    #[repr(C)]
    struct IDXGIAdapter1 {
        lp_vtbl: *const IDXGIAdapter1Vtbl,
    }

    #[repr(C)]
    struct IDXGIAdapter1Vtbl {
        // IUnknown (slots 0..=2)
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        release: unsafe extern "system" fn(this: *mut IDXGIAdapter1) -> u32,
        // IDXGIObject (slots 3..=6)
        _set_private_data: *const c_void,
        _set_private_data_interface: *const c_void,
        _get_private_data: *const c_void,
        _get_parent: *const c_void,
        // IDXGIAdapter (slots 7..=9)
        _enum_outputs: *const c_void,
        _get_desc: *const c_void,
        _check_interface_support: *const c_void,
        // IDXGIAdapter1 (slot 10)
        get_desc1: unsafe extern "system" fn(
            this: *mut IDXGIAdapter1,
            p_desc: *mut DxgiAdapterDesc1,
        ) -> HResult,
    }

    #[link(name = "dxgi")]
    extern "system" {
        fn CreateDXGIFactory1(riid: *const Guid, pp_factory: *mut *mut c_void) -> HResult;
    }

    /// RAII COM wrapper for `IDXGIFactory1` ensuring `Release()` is always called on drop.
    struct DxgiFactory1Guard {
        ptr: NonNull<IDXGIFactory1>,
    }

    impl DxgiFactory1Guard {
        fn create() -> Option<Self> {
            let mut raw: *mut c_void = std::ptr::null_mut();
            // SAFETY: Strictly read-only DXGI factory query; no D3D/Vulkan device is created.
            let hr = unsafe { CreateDXGIFactory1(&IID_IDXGI_FACTORY1, &mut raw) };
            if hr < 0 {
                return None;
            }
            NonNull::new(raw.cast::<IDXGIFactory1>()).map(|ptr| Self { ptr })
        }

        fn enum_adapter1(&self, index: u32) -> Result<DxgiAdapter1Guard, HResult> {
            let mut adapter_ptr: *mut IDXGIAdapter1 = std::ptr::null_mut();
            // SAFETY: `self.ptr` is an owned live `IDXGIFactory1` COM pointer with valid vtable.
            let hr = unsafe {
                let vtbl = (*self.ptr.as_ptr()).lp_vtbl;
                ((*vtbl).enum_adapters1)(self.ptr.as_ptr(), index, &mut adapter_ptr)
            };
            if hr < 0 {
                return Err(hr);
            }
            NonNull::new(adapter_ptr)
                .map(|ptr| DxgiAdapter1Guard { ptr })
                .ok_or(DXGI_ERROR_NOT_FOUND)
        }
    }

    impl Drop for DxgiFactory1Guard {
        fn drop(&mut self) {
            // SAFETY: `self.ptr` is an owned live COM pointer released exactly once on drop.
            unsafe {
                let vtbl = (*self.ptr.as_ptr()).lp_vtbl;
                ((*vtbl).release)(self.ptr.as_ptr());
            }
        }
    }

    /// RAII COM wrapper for `IDXGIAdapter1` ensuring `Release()` is always called on drop.
    struct DxgiAdapter1Guard {
        ptr: NonNull<IDXGIAdapter1>,
    }

    impl DxgiAdapter1Guard {
        fn get_desc1(&self) -> Option<DxgiAdapterDesc1> {
            let mut desc = MaybeUninit::<DxgiAdapterDesc1>::zeroed();
            // SAFETY: `self.ptr` is an owned live `IDXGIAdapter1` pointer and `desc` is writable.
            let hr = unsafe {
                let vtbl = (*self.ptr.as_ptr()).lp_vtbl;
                ((*vtbl).get_desc1)(self.ptr.as_ptr(), desc.as_mut_ptr())
            };
            if hr < 0 {
                return None;
            }
            // SAFETY: `GetDesc1` succeeded and initialized the zeroed `DXGI_ADAPTER_DESC1`.
            Some(unsafe { desc.assume_init() })
        }
    }

    impl Drop for DxgiAdapter1Guard {
        fn drop(&mut self) {
            // SAFETY: `self.ptr` is an owned live COM pointer released exactly once on drop.
            unsafe {
                let vtbl = (*self.ptr.as_ptr()).lp_vtbl;
                ((*vtbl).release)(self.ptr.as_ptr());
            }
        }
    }

    fn decode_utf16_nul_terminated(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len]).trim().to_string()
    }

    fn desc_to_adapter_info(desc: &DxgiAdapterDesc1) -> DxgiAdapterInfo {
        let name = decode_utf16_nul_terminated(&desc.description);
        let dedicated_vram_mb = (desc.dedicated_video_memory as u64) / BYTES_PER_MIB;
        let shared_system_mem_mb = (desc.shared_system_memory as u64) / BYTES_PER_MIB;
        let is_remote = (desc.flags & DXGI_ADAPTER_FLAG_REMOTE) != 0;
        let is_software = (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0
            || desc.vendor_id == PCI_VENDOR_MICROSOFT;
        let vendor = if is_software {
            GpuVendor::Software
        } else {
            GpuVendor::from_vendor_id(desc.vendor_id)
        };
        let supports_dxgi_shared_texture =
            !is_software && !is_remote && (dedicated_vram_mb > 0 || shared_system_mem_mb > 0);

        DxgiAdapterInfo {
            name,
            vendor,
            vendor_id: desc.vendor_id,
            device_id: desc.device_id,
            dedicated_vram_mb,
            shared_system_mem_mb,
            is_software,
            supports_dxgi_shared_texture,
        }
    }

    pub(super) fn enumerate_dxgi_adapters_impl() -> Vec<DxgiAdapterInfo> {
        let Some(factory) = DxgiFactory1Guard::create() else {
            return Vec::new();
        };
        let mut adapters = Vec::new();
        let mut seen_luids: Vec<(u32, i32)> = Vec::new();
        for idx in 0..MAX_DXGI_ADAPTERS {
            match factory.enum_adapter1(idx) {
                Ok(adapter) => {
                    if let Some(desc) = adapter.get_desc1() {
                        let luid = (desc.adapter_luid.low_part, desc.adapter_luid.high_part);
                        if luid != (0, 0) {
                            if seen_luids.contains(&luid) {
                                continue;
                            }
                            seen_luids.push(luid);
                        }
                        adapters.push(desc_to_adapter_info(&desc));
                    }
                }
                Err(hr) if hr == DXGI_ERROR_NOT_FOUND => break,
                Err(_) => break,
            }
        }
        adapters
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_hw_adapter(
        name: &str,
        vendor: GpuVendor,
        vendor_id: u32,
        vram_mb: u64,
        shared_mb: u64,
    ) -> DxgiAdapterInfo {
        DxgiAdapterInfo {
            name: name.to_string(),
            vendor,
            vendor_id,
            device_id: 0x1234,
            dedicated_vram_mb: vram_mb,
            shared_system_mem_mb: shared_mb,
            is_software: false,
            supports_dxgi_shared_texture: true,
        }
    }

    fn sample_software_adapter() -> DxgiAdapterInfo {
        DxgiAdapterInfo {
            name: "Microsoft Basic Render Driver".to_string(),
            vendor: GpuVendor::Software,
            vendor_id: PCI_VENDOR_MICROSOFT,
            device_id: 0x008C,
            dedicated_vram_mb: 0,
            shared_system_mem_mb: 16384,
            is_software: true,
            supports_dxgi_shared_texture: false,
        }
    }

    #[test]
    fn classifies_pci_vendor_ids_accurately() {
        assert_eq!(GpuVendor::from_vendor_id(0x8086), GpuVendor::Intel);
        assert_eq!(GpuVendor::from_vendor_id(0x1002), GpuVendor::Amd);
        assert_eq!(GpuVendor::from_vendor_id(0x10DE), GpuVendor::Nvidia);
        assert_eq!(GpuVendor::from_vendor_id(0x1414), GpuVendor::Software);
        assert_eq!(GpuVendor::from_vendor_id(0x0000), GpuVendor::Unknown);
        assert_eq!(GpuVendor::from_vendor_id(0xDEAD), GpuVendor::Unknown);
    }

    #[test]
    fn driver_hold_and_force_software_qa_always_fail_closed_to_swiftshader() {
        let adapters = vec![
            sample_hw_adapter(
                "NVIDIA GeForce RTX 4090",
                GpuVendor::Nvidia,
                0x10DE,
                24576,
                16384,
            ),
            sample_hw_adapter(
                "AMD Radeon RX 7900 XTX",
                GpuVendor::Amd,
                0x1002,
                24576,
                16384,
            ),
            sample_software_adapter(),
        ];

        let all_requested = [
            GraphicsBackend::Auto,
            GraphicsBackend::Vulkan,
            GraphicsBackend::Direct3d11,
            GraphicsBackend::Angle,
            GraphicsBackend::OpenGlEs,
            GraphicsBackend::SwiftShader,
        ];

        for requested in all_requested {
            // driver_hold_blocks_hw = true
            let rec_hold = recommend_graphics_backend(&adapters, requested, true, false);
            assert_eq!(rec_hold.backend, GraphicsBackend::SwiftShader);
            assert!(!rec_hold.prefer_zero_copy_dxgi);
            assert!(rec_hold.reason.contains("driver_health_hold"));

            // force_software_qa = true
            let rec_qa = recommend_graphics_backend(&adapters, requested, false, true);
            assert_eq!(rec_qa.backend, GraphicsBackend::SwiftShader);
            assert!(!rec_qa.prefer_zero_copy_dxgi);
            assert!(rec_qa.reason.contains("force_software_qa"));

            // both true
            let rec_both = recommend_graphics_backend(&adapters, requested, true, true);
            assert_eq!(rec_both.backend, GraphicsBackend::SwiftShader);
            assert!(!rec_both.prefer_zero_copy_dxgi);
        }
    }

    #[test]
    fn falls_back_to_swiftshader_when_only_software_or_no_adapters_present() {
        let rec_empty = recommend_graphics_backend(&[], GraphicsBackend::Auto, false, false);
        assert_eq!(rec_empty.backend, GraphicsBackend::SwiftShader);
        assert!(!rec_empty.prefer_zero_copy_dxgi);

        let sw_only = vec![sample_software_adapter()];
        let rec_sw = recommend_graphics_backend(&sw_only, GraphicsBackend::Vulkan, false, false);
        assert_eq!(rec_sw.backend, GraphicsBackend::SwiftShader);
        assert!(!rec_sw.prefer_zero_copy_dxgi);
    }

    #[test]
    fn recommends_hardware_backend_and_zero_copy_when_safe() {
        let adapters = vec![
            sample_hw_adapter("Intel(R) UHD Graphics", GpuVendor::Intel, 0x8086, 128, 8192),
            sample_hw_adapter(
                "NVIDIA GeForce RTX 4070",
                GpuVendor::Nvidia,
                0x10DE,
                12288,
                16384,
            ),
            sample_software_adapter(),
        ];

        let rec_auto = recommend_graphics_backend(&adapters, GraphicsBackend::Auto, false, false);
        assert_eq!(rec_auto.backend, GraphicsBackend::Vulkan);
        assert!(rec_auto.prefer_zero_copy_dxgi);
        assert!(rec_auto.reason.contains("RTX 4070"));

        let rec_d3d11 =
            recommend_graphics_backend(&adapters, GraphicsBackend::Direct3d11, false, false);
        assert_eq!(rec_d3d11.backend, GraphicsBackend::Direct3d11);
        assert!(rec_d3d11.prefer_zero_copy_dxgi);

        let rec_angle = recommend_graphics_backend(&adapters, GraphicsBackend::Angle, false, false);
        assert_eq!(rec_angle.backend, GraphicsBackend::Angle);
        assert!(rec_angle.prefer_zero_copy_dxgi);

        let rec_gles =
            recommend_graphics_backend(&adapters, GraphicsBackend::OpenGlEs, false, false);
        assert_eq!(rec_gles.backend, GraphicsBackend::OpenGlEs);
        assert!(!rec_gles.prefer_zero_copy_dxgi);

        let rec_sw_explicit =
            recommend_graphics_backend(&adapters, GraphicsBackend::SwiftShader, false, false);
        assert_eq!(rec_sw_explicit.backend, GraphicsBackend::SwiftShader);
        assert!(!rec_sw_explicit.prefer_zero_copy_dxgi);

        // Hardware adapter without DXGI shared texture support must disable prefer_zero_copy_dxgi.
        let mut no_shared = sample_hw_adapter("Remote AMD GPU", GpuVendor::Amd, 0x1002, 8192, 8192);
        no_shared.supports_dxgi_shared_texture = false;
        let rec_no_shared =
            recommend_graphics_backend(&[no_shared], GraphicsBackend::Auto, false, false);
        assert_eq!(rec_no_shared.backend, GraphicsBackend::Vulkan);
        assert!(!rec_no_shared.prefer_zero_copy_dxgi);
    }

    #[test]
    fn unknown_hw_vendor_prefers_direct3d11_on_auto() {
        let adapters = vec![sample_hw_adapter(
            "Virtual Paravirt Display",
            GpuVendor::Unknown,
            0x1AF4,
            1024,
            4096,
        )];
        let rec = recommend_graphics_backend(&adapters, GraphicsBackend::Auto, false, false);
        assert_eq!(rec.backend, GraphicsBackend::Direct3d11);
        assert!(rec.prefer_zero_copy_dxgi);
    }

    #[cfg(all(windows, target_pointer_width = "64"))]
    #[test]
    fn dxgi_adapter_desc1_matches_win64_abi_size() {
        assert_eq!(std::mem::size_of::<win32_dxgi::DxgiAdapterDesc1>(), 312);
    }

    #[cfg(windows)]
    #[test]
    fn live_readonly_dxgi_enumeration_returns_adapters_without_device_creation() {
        let adapters = enumerate_dxgi_adapters();
        assert!(
            !adapters.is_empty(),
            "expected at least one DXGI adapter on Windows (hardware or Microsoft Basic Render Driver)"
        );
        for adapter in &adapters {
            assert!(
                !adapter.name.is_empty(),
                "DXGI adapter description should not be empty: {adapter:?}"
            );
            if adapter.is_software {
                assert!(!adapter.supports_dxgi_shared_texture);
            }
            eprintln!(
                "[dxgi_probe] adapter='{}' vendor={:?} (0x{:04X}:0x{:04X}) vram={}MB shared={}MB software={} shared_tex={}",
                adapter.name,
                adapter.vendor,
                adapter.vendor_id,
                adapter.device_id,
                adapter.dedicated_vram_mb,
                adapter.shared_system_mem_mb,
                adapter.is_software,
                adapter.supports_dxgi_shared_texture,
            );
        }

        // Verify fail-closed guarantee against live enumerated adapters too.
        let held = recommend_graphics_backend(&adapters, GraphicsBackend::Auto, true, false);
        assert_eq!(held.backend, GraphicsBackend::SwiftShader);
        assert!(!held.prefer_zero_copy_dxgi);
    }
}
