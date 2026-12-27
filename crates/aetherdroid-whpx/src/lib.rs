//! Native Windows Hypervisor Platform (`WinHvPlatform.dll`) Virtual Machine Monitor.
//!
//! Zero custom kernel drivers. Runs directly on Windows 10/11 WHPX alongside
//! VBS/HVCI, Secure Boot, WSL2, and Docker Desktop.

use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::time::Instant;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WhpxError {
    #[error("Windows Hypervisor Platform is not available on this host")]
    NotAvailable,
    #[error("WHPX API call `{api}` failed with HRESULT 0x{hr:08X}")]
    ApiError { api: &'static str, hr: u32 },
    #[error("memory allocation failed for {bytes} bytes")]
    AllocationFailed { bytes: usize },
    #[error("guest physical address 0x{gpa:X} out of bounds (ram={ram_size})")]
    GpaOutOfBounds { gpa: u64, ram_size: usize },
    #[error("invalid Linux bzImage: {0}")]
    InvalidKernel(String),
    #[error("unsupported platform (WHPX requires Windows)")]
    UnsupportedPlatform,
}

pub type Result<T> = std::result::Result<T, WhpxError>;

/// Host WHPX hardware virtualization capability report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhpxCapabilities {
    pub hypervisor_present: bool,
    pub features_bits: u64,
    pub extended_vm_exits_bits: u64,
}

/// Summary of a WHPX VM execution run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VmRunReport {
    pub vm_exits: u64,
    pub halted_cleanly: bool,
    pub elapsed_ms: u64,
    pub serial_output: String,
    pub last_exit_reason: u32,
}

#[cfg(windows)]
#[allow(dead_code, non_camel_case_types, clippy::upper_case_acronyms)]
mod ffi {
    use std::ffi::c_void;

    pub type HRESULT = i32;
    pub type WHV_PARTITION_HANDLE = *mut c_void;

    pub const S_OK: HRESULT = 0;

    // WHV_CAPABILITY_CODE
    pub const WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT: u32 = 0x0000_0000;
    pub const WHV_CAPABILITY_CODE_FEATURES: u32 = 0x0000_0001;
    pub const WHV_CAPABILITY_CODE_EXTENDED_VM_EXITS: u32 = 0x0000_0002;

    // WHV_PARTITION_PROPERTY_CODE
    pub const WHV_PARTITION_PROPERTY_CODE_EXTENDED_VM_EXITS: u32 = 0x0000_0001;
    pub const WHV_PARTITION_PROPERTY_CODE_PROCESSOR_COUNT: u32 = 0x0000_1FFF;

    // WHV_MAP_GPA_RANGE_FLAGS
    pub const WHV_MAP_GPA_RANGE_FLAG_READ: u32 = 0x0000_0001;
    pub const WHV_MAP_GPA_RANGE_FLAG_WRITE: u32 = 0x0000_0002;
    pub const WHV_MAP_GPA_RANGE_FLAG_EXECUTE: u32 = 0x0000_0004;

    // WHV_REGISTER_NAME
    pub const WHV_X64_REGISTER_RAX: u32 = 0x0000_0000;
    pub const WHV_X64_REGISTER_RCX: u32 = 0x0000_0001;
    pub const WHV_X64_REGISTER_RDX: u32 = 0x0000_0002;
    pub const WHV_X64_REGISTER_RBX: u32 = 0x0000_0003;
    pub const WHV_X64_REGISTER_RSP: u32 = 0x0000_0004;
    pub const WHV_X64_REGISTER_RBP: u32 = 0x0000_0005;
    pub const WHV_X64_REGISTER_RSI: u32 = 0x0000_0006;
    pub const WHV_X64_REGISTER_RDI: u32 = 0x0000_0007;
    pub const WHV_X64_REGISTER_RIP: u32 = 0x0000_0010;
    pub const WHV_X64_REGISTER_RFLAGS: u32 = 0x0000_0011;
    pub const WHV_X64_REGISTER_ES: u32 = 0x0000_0012;
    pub const WHV_X64_REGISTER_CS: u32 = 0x0000_0013;
    pub const WHV_X64_REGISTER_SS: u32 = 0x0000_0014;
    pub const WHV_X64_REGISTER_DS: u32 = 0x0000_0015;
    pub const WHV_X64_REGISTER_CR0: u32 = 0x0000_001C;
    pub const WHV_X64_REGISTER_CR3: u32 = 0x0000_001E;
    pub const WHV_X64_REGISTER_CR4: u32 = 0x0000_001F;
    pub const WHV_X64_REGISTER_EFER: u32 = 0x0000_2001;

    // WHV_RUN_VP_EXIT_REASON
    pub const WHV_RUN_VP_EXIT_REASON_NONE: u32 = 0x0000_0000;
    pub const WHV_RUN_VP_EXIT_REASON_MEMORY_ACCESS: u32 = 0x0000_0001;
    pub const WHV_RUN_VP_EXIT_REASON_X64_IO_PORT_ACCESS: u32 = 0x0000_0002;
    pub const WHV_RUN_VP_EXIT_REASON_UNRECOVERABLE_EXCEPTION: u32 = 0x0000_0004;
    pub const WHV_RUN_VP_EXIT_REASON_X64_MSR_ACCESS: u32 = 0x0000_1000;
    pub const WHV_RUN_VP_EXIT_REASON_X64_CPUID: u32 = 0x0000_1001;
    pub const WHV_RUN_VP_EXIT_REASON_X64_HALT: u32 = 0x0000_0008;
    pub const WHV_RUN_VP_EXIT_REASON_CANCELED: u32 = 0x0000_2001;

    // VirtualAlloc constants
    pub const MEM_COMMIT: u32 = 0x0000_1000;
    pub const MEM_RESERVE: u32 = 0x0000_2000;
    pub const MEM_RELEASE: u32 = 0x0000_8000;
    pub const PAGE_READWRITE: u32 = 0x04;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct WhvX64SegmentRegister {
        pub base: u64,
        pub limit: u32,
        pub selector: u16,
        pub attributes: u16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union WhvRegisterValue {
        pub reg64: u64,
        pub reg128: [u64; 2],
        pub segment: WhvX64SegmentRegister,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct WhvVpExitContextHeader {
        pub vp_state: u16,
        pub instruction_length_and_cr8: u8,
        pub reserved: u8,
        pub reserved2: u32,
        pub cs: WhvX64SegmentRegister,
        pub rip: u64,
        pub rflags: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct WhvX64IoPortAccessContext {
        pub instruction_byte_count: u8,
        pub reserved_hdr: [u8; 3],
        pub instruction_bytes: [u8; 16],
        pub access_info: u32,
        pub port_number: u16,
        pub reserved: [u16; 3],
        pub rax: u64,
        pub rcx: u64,
        pub rsi: u64,
        pub rdi: u64,
        pub ds: WhvX64SegmentRegister,
        pub es: WhvX64SegmentRegister,
    }

    const _: () = assert!(std::mem::size_of::<WhvVpExitContextHeader>() == 40);
    const _: () = assert!(std::mem::size_of::<WhvX64IoPortAccessContext>() == 96);

    /// Fixed-size buffer covering Microsoft's `WHV_RUN_VP_EXIT_CONTEXT` (256 bytes safe upper bound).
    #[repr(C, align(8))]
    #[derive(Clone, Copy)]
    pub struct WhvRunVpExitContextRaw {
        pub exit_reason: u32,
        pub reserved: u32,
        pub vp_context: WhvVpExitContextHeader,
        pub payload: [u8; 200],
    }

    impl Default for WhvRunVpExitContextRaw {
        fn default() -> Self {
            unsafe { std::mem::zeroed() }
        }
    }

    #[link(name = "WinHvPlatform")]
    extern "system" {
        pub fn WHvGetCapability(
            capability_code: u32,
            capability_buffer: *mut c_void,
            capability_buffer_size_in_bytes: u32,
            written_size_in_bytes: *mut u32,
        ) -> HRESULT;

        pub fn WHvCreatePartition(partition: *mut WHV_PARTITION_HANDLE) -> HRESULT;
        pub fn WHvDeletePartition(partition: WHV_PARTITION_HANDLE) -> HRESULT;
        pub fn WHvSetupPartition(partition: WHV_PARTITION_HANDLE) -> HRESULT;

        pub fn WHvSetPartitionProperty(
            partition: WHV_PARTITION_HANDLE,
            property_code: u32,
            property_buffer: *const c_void,
            property_buffer_size_in_bytes: u32,
        ) -> HRESULT;

        pub fn WHvMapGpaRange(
            partition: WHV_PARTITION_HANDLE,
            source_address: *const c_void,
            guest_address: u64,
            size_in_bytes: u64,
            flags: u32,
        ) -> HRESULT;

        pub fn WHvUnmapGpaRange(
            partition: WHV_PARTITION_HANDLE,
            guest_address: u64,
            size_in_bytes: u64,
        ) -> HRESULT;

        pub fn WHvCreateVirtualProcessor(
            partition: WHV_PARTITION_HANDLE,
            vp_index: u32,
            flags: u32,
        ) -> HRESULT;

        pub fn WHvDeleteVirtualProcessor(partition: WHV_PARTITION_HANDLE, vp_index: u32)
            -> HRESULT;

        pub fn WHvGetVirtualProcessorRegisters(
            partition: WHV_PARTITION_HANDLE,
            vp_index: u32,
            register_names: *const u32,
            register_count: u32,
            register_values: *mut WhvRegisterValue,
        ) -> HRESULT;

        pub fn WHvSetVirtualProcessorRegisters(
            partition: WHV_PARTITION_HANDLE,
            vp_index: u32,
            register_names: *const u32,
            register_count: u32,
            register_values: *const WhvRegisterValue,
        ) -> HRESULT;

        pub fn WHvRunVirtualProcessor(
            partition: WHV_PARTITION_HANDLE,
            vp_index: u32,
            exit_context: *mut c_void,
            exit_context_size_in_bytes: u32,
        ) -> HRESULT;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn VirtualAlloc(
            lp_address: *mut c_void,
            dw_size: usize,
            fl_allocation_type: u32,
            fl_protect: u32,
        ) -> *mut c_void;

        pub fn VirtualFree(lp_address: *mut c_void, dw_size: usize, dw_free_type: u32) -> i32;
    }
}

/// Query host Windows Hypervisor Platform capabilities.
pub fn query_capabilities() -> Result<WhpxCapabilities> {
    #[cfg(windows)]
    unsafe {
        let mut present: u64 = 0;
        let mut written: u32 = 0;
        let hr = ffi::WHvGetCapability(
            ffi::WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT,
            &mut present as *mut u64 as *mut c_void,
            8,
            &mut written,
        );
        if hr != ffi::S_OK {
            return Err(WhpxError::ApiError {
                api: "WHvGetCapability(HypervisorPresent)",
                hr: hr as u32,
            });
        }

        let mut features: u64 = 0;
        let _ = ffi::WHvGetCapability(
            ffi::WHV_CAPABILITY_CODE_FEATURES,
            &mut features as *mut u64 as *mut c_void,
            8,
            &mut written,
        );

        let mut exits: u64 = 0;
        let _ = ffi::WHvGetCapability(
            ffi::WHV_CAPABILITY_CODE_EXTENDED_VM_EXITS,
            &mut exits as *mut u64 as *mut c_void,
            8,
            &mut written,
        );

        Ok(WhpxCapabilities {
            hypervisor_present: (present & 1) != 0,
            features_bits: features,
            extended_vm_exits_bits: exits,
        })
    }
    #[cfg(not(windows))]
    {
        Err(WhpxError::UnsupportedPlatform)
    }
}

/// Page-aligned guest physical memory backed by Win32 `VirtualAlloc`.
pub struct GuestMemory {
    ptr: *mut u8,
    size: usize,
}

unsafe impl Send for GuestMemory {}
unsafe impl Sync for GuestMemory {}

impl GuestMemory {
    pub fn allocate(size_bytes: usize) -> Result<Self> {
        let aligned = (size_bytes + 4095) & !4095;
        #[cfg(windows)]
        unsafe {
            let ptr = ffi::VirtualAlloc(
                std::ptr::null_mut(),
                aligned,
                ffi::MEM_COMMIT | ffi::MEM_RESERVE,
                ffi::PAGE_READWRITE,
            ) as *mut u8;
            if ptr.is_null() {
                return Err(WhpxError::AllocationFailed { bytes: aligned });
            }
            Ok(Self { ptr, size: aligned })
        }
        #[cfg(not(windows))]
        {
            let _ = aligned;
            Err(WhpxError::UnsupportedPlatform)
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.ptr
    }

    pub fn write_slice(&mut self, gpa: u64, data: &[u8]) -> Result<()> {
        let end = gpa as usize + data.len();
        if end > self.size {
            return Err(WhpxError::GpaOutOfBounds {
                gpa,
                ram_size: self.size,
            });
        }
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), self.ptr.add(gpa as usize), data.len());
        }
        Ok(())
    }

    pub fn read_slice(&self, gpa: u64, out: &mut [u8]) -> Result<()> {
        let end = gpa as usize + out.len();
        if end > self.size {
            return Err(WhpxError::GpaOutOfBounds {
                gpa,
                ram_size: self.size,
            });
        }
        unsafe {
            std::ptr::copy_nonoverlapping(self.ptr.add(gpa as usize), out.as_mut_ptr(), out.len());
        }
        Ok(())
    }
}

impl Drop for GuestMemory {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.ptr.is_null() {
                ffi::VirtualFree(self.ptr as *mut c_void, 0, ffi::MEM_RELEASE);
            }
        }
    }
}

/// Parsed Linux x86_64 bzImage header for Direct Kernel Boot.
#[derive(Debug, Clone)]
pub struct BzImageInfo {
    pub setup_sects: usize,
    pub protocol_version: u16,
    pub protected_mode_offset: usize,
    pub protected_mode_size: usize,
}

impl BzImageInfo {
    /// Parse a standard Linux x86_64 `bzImage` header (magic `"HdrS"` at offset `0x202`).
    pub fn parse(image: &[u8]) -> Result<Self> {
        if image.len() < 0x260 {
            return Err(WhpxError::InvalidKernel(
                "image smaller than boot header".into(),
            ));
        }
        if &image[0x202..0x206] != b"HdrS" {
            return Err(WhpxError::InvalidKernel(
                "missing HdrS magic at 0x202".into(),
            ));
        }
        let setup_sects = match image[0x1F1] {
            0 => 4usize,
            n => n as usize,
        };
        let protocol_version = u16::from_le_bytes([image[0x206], image[0x207]]);
        let protected_mode_offset = (setup_sects + 1) * 512;
        if protected_mode_offset >= image.len() {
            return Err(WhpxError::InvalidKernel(
                "protected mode kernel offset past EOF".into(),
            ));
        }
        Ok(Self {
            setup_sects,
            protocol_version,
            protected_mode_offset,
            protected_mode_size: image.len() - protected_mode_offset,
        })
    }
}

/// Native WHPX Virtual Machine instance with COM1 serial capture and vCPU execution loop.
#[cfg(windows)]
pub struct WhpxVm {
    handle: ffi::WHV_PARTITION_HANDLE,
    vcpu_count: u32,
    memory: GuestMemory,
}

#[cfg(windows)]
impl WhpxVm {
    /// Create a new hardware-accelerated WHPX partition with `vcpu_count` vCPUs and `ram_mb` MiB RAM.
    pub fn create(vcpu_count: u32, ram_mb: usize) -> Result<Self> {
        let caps = query_capabilities()?;
        if !caps.hypervisor_present {
            return Err(WhpxError::NotAvailable);
        }

        let mut handle: ffi::WHV_PARTITION_HANDLE = std::ptr::null_mut();
        unsafe {
            let hr = ffi::WHvCreatePartition(&mut handle);
            if hr != ffi::S_OK {
                return Err(WhpxError::ApiError {
                    api: "WHvCreatePartition",
                    hr: hr as u32,
                });
            }

            let hr = ffi::WHvSetPartitionProperty(
                handle,
                ffi::WHV_PARTITION_PROPERTY_CODE_PROCESSOR_COUNT,
                &vcpu_count as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
            if hr != ffi::S_OK {
                ffi::WHvDeletePartition(handle);
                return Err(WhpxError::ApiError {
                    api: "WHvSetPartitionProperty(ProcessorCount)",
                    hr: hr as u32,
                });
            }

            // Enable X64Halt & X64Cpuid exits so the VMM can cleanly intercept HLT/CPUID.
            let extended_exits: u64 = (1 << 0) | (1 << 1); // X64CpuidExit | X64MsrExit
            let _ = ffi::WHvSetPartitionProperty(
                handle,
                ffi::WHV_PARTITION_PROPERTY_CODE_EXTENDED_VM_EXITS,
                &extended_exits as *const u64 as *const c_void,
                std::mem::size_of::<u64>() as u32,
            );

            let hr = ffi::WHvSetupPartition(handle);
            if hr != ffi::S_OK {
                ffi::WHvDeletePartition(handle);
                return Err(WhpxError::ApiError {
                    api: "WHvSetupPartition",
                    hr: hr as u32,
                });
            }

            let memory = GuestMemory::allocate(ram_mb * 1024 * 1024)?;
            let hr = ffi::WHvMapGpaRange(
                handle,
                memory.as_ptr() as *const c_void,
                0,
                memory.size() as u64,
                ffi::WHV_MAP_GPA_RANGE_FLAG_READ
                    | ffi::WHV_MAP_GPA_RANGE_FLAG_WRITE
                    | ffi::WHV_MAP_GPA_RANGE_FLAG_EXECUTE,
            );
            if hr != ffi::S_OK {
                ffi::WHvDeletePartition(handle);
                return Err(WhpxError::ApiError {
                    api: "WHvMapGpaRange",
                    hr: hr as u32,
                });
            }

            for vp in 0..vcpu_count {
                let hr = ffi::WHvCreateVirtualProcessor(handle, vp, 0);
                if hr != ffi::S_OK {
                    ffi::WHvDeletePartition(handle);
                    return Err(WhpxError::ApiError {
                        api: "WHvCreateVirtualProcessor",
                        hr: hr as u32,
                    });
                }
            }

            Ok(Self {
                handle,
                vcpu_count,
                memory,
            })
        }
    }

    pub fn memory_mut(&mut self) -> &mut GuestMemory {
        &mut self.memory
    }

    pub fn memory(&self) -> &GuestMemory {
        &self.memory
    }

    /// Configure vCPU 0 in 16-bit real mode at `entry_rip` (with flat CS=DS=SS=ES=0).
    pub fn setup_real_mode_vcpu0(&mut self, entry_rip: u64) -> Result<()> {
        let flat_seg = ffi::WhvX64SegmentRegister {
            base: 0,
            limit: 0xFFFF,
            selector: 0,
            attributes: 0x0093,
        };
        let code_seg = ffi::WhvX64SegmentRegister {
            base: 0,
            limit: 0xFFFF,
            selector: 0,
            attributes: 0x009B,
        };

        let names = [
            ffi::WHV_X64_REGISTER_CS,
            ffi::WHV_X64_REGISTER_DS,
            ffi::WHV_X64_REGISTER_ES,
            ffi::WHV_X64_REGISTER_SS,
            ffi::WHV_X64_REGISTER_RIP,
            ffi::WHV_X64_REGISTER_RFLAGS,
        ];
        let values = [
            ffi::WhvRegisterValue { segment: code_seg },
            ffi::WhvRegisterValue { segment: flat_seg },
            ffi::WhvRegisterValue { segment: flat_seg },
            ffi::WhvRegisterValue { segment: flat_seg },
            ffi::WhvRegisterValue { reg64: entry_rip },
            ffi::WhvRegisterValue { reg64: 0x2 },
        ];

        unsafe {
            let hr = ffi::WHvSetVirtualProcessorRegisters(
                self.handle,
                0,
                names.as_ptr(),
                names.len() as u32,
                values.as_ptr(),
            );
            if hr != ffi::S_OK {
                return Err(WhpxError::ApiError {
                    api: "WHvSetVirtualProcessorRegisters",
                    hr: hr as u32,
                });
            }
        }
        Ok(())
    }

    /// Run vCPU 0 until `HLT`, cancellation, or `max_exits`. Emulates COM1 (`0x3F8..=0x3FF`) UART.
    pub fn run_vcpu0(&mut self, max_exits: u64) -> Result<VmRunReport> {
        let start = Instant::now();
        let mut serial_bytes = Vec::new();
        let mut exits = 0u64;
        let mut halted_cleanly = false;
        let mut last_exit_reason = 0u32;

        while exits < max_exits {
            let mut ctx = ffi::WhvRunVpExitContextRaw::default();
            let hr = unsafe {
                ffi::WHvRunVirtualProcessor(
                    self.handle,
                    0,
                    &mut ctx as *mut _ as *mut c_void,
                    std::mem::size_of::<ffi::WhvRunVpExitContextRaw>() as u32,
                )
            };
            if hr != ffi::S_OK {
                return Err(WhpxError::ApiError {
                    api: "WHvRunVirtualProcessor",
                    hr: hr as u32,
                });
            }
            exits += 1;
            last_exit_reason = ctx.exit_reason;

            match ctx.exit_reason {
                ffi::WHV_RUN_VP_EXIT_REASON_X64_HALT => {
                    halted_cleanly = true;
                    break;
                }
                ffi::WHV_RUN_VP_EXIT_REASON_CANCELED | ffi::WHV_RUN_VP_EXIT_REASON_NONE => {
                    break;
                }
                ffi::WHV_RUN_VP_EXIT_REASON_X64_IO_PORT_ACCESS => {
                    let io: ffi::WhvX64IoPortAccessContext =
                        unsafe { std::ptr::read_unaligned(ctx.payload.as_ptr() as *const _) };
                    let is_write = (io.access_info & 1) != 0;
                    let instr_len = (ctx.vp_context.instruction_length_and_cr8 & 0x0F) as u64;
                    let next_rip = ctx.vp_context.rip.wrapping_add(instr_len);

                    if is_write {
                        if io.port_number == 0x3F8 {
                            serial_bytes.push((io.rax & 0xFF) as u8);
                        }
                        self.set_reg64(ffi::WHV_X64_REGISTER_RIP, next_rip)?;
                    } else {
                        // COM1 Line Status Register (0x3FD): Transmitter Holding Register Empty (0x60)
                        let read_val: u64 = if io.port_number == 0x3FD { 0x60 } else { 0x00 };
                        let names = [ffi::WHV_X64_REGISTER_RAX, ffi::WHV_X64_REGISTER_RIP];
                        let values = [
                            ffi::WhvRegisterValue { reg64: read_val },
                            ffi::WhvRegisterValue { reg64: next_rip },
                        ];
                        unsafe {
                            let hr = ffi::WHvSetVirtualProcessorRegisters(
                                self.handle,
                                0,
                                names.as_ptr(),
                                2,
                                values.as_ptr(),
                            );
                            if hr != ffi::S_OK {
                                return Err(WhpxError::ApiError {
                                    api: "WHvSetVirtualProcessorRegisters(IO)",
                                    hr: hr as u32,
                                });
                            }
                        }
                    }
                }
                ffi::WHV_RUN_VP_EXIT_REASON_UNRECOVERABLE_EXCEPTION
                | ffi::WHV_RUN_VP_EXIT_REASON_MEMORY_ACCESS => {
                    break;
                }
                _ => {
                    let instr_len =
                        (ctx.vp_context.instruction_length_and_cr8 & 0x0F).max(1) as u64;
                    self.set_reg64(
                        ffi::WHV_X64_REGISTER_RIP,
                        ctx.vp_context.rip.wrapping_add(instr_len),
                    )?;
                }
            }
        }

        Ok(VmRunReport {
            vm_exits: exits,
            halted_cleanly,
            elapsed_ms: start.elapsed().as_millis() as u64,
            serial_output: String::from_utf8_lossy(&serial_bytes).into_owned(),
            last_exit_reason,
        })
    }

    fn set_reg64(&self, reg: u32, val: u64) -> Result<()> {
        let value = ffi::WhvRegisterValue { reg64: val };
        unsafe {
            let hr = ffi::WHvSetVirtualProcessorRegisters(self.handle, 0, &reg, 1, &value);
            if hr != ffi::S_OK {
                return Err(WhpxError::ApiError {
                    api: "WHvSetVirtualProcessorRegisters",
                    hr: hr as u32,
                });
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for WhpxVm {
    fn drop(&mut self) {
        unsafe {
            for vp in 0..self.vcpu_count {
                let _ = ffi::WHvDeleteVirtualProcessor(self.handle, vp);
            }
            let _ = ffi::WHvUnmapGpaRange(self.handle, 0, self.memory.size() as u64);
            let _ = ffi::WHvDeletePartition(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bzimage_parser_validates_hdrs_magic() {
        let mut fake = vec![0u8; 4096];
        fake[0x1F1] = 2; // 2 setup sectors -> protected mode at (2+1)*512 = 1536
        fake[0x202..0x206].copy_from_slice(b"HdrS");
        fake[0x206..0x208].copy_from_slice(&0x020Fu16.to_le_bytes());

        let info = BzImageInfo::parse(&fake).expect("valid bzImage header");
        assert_eq!(info.setup_sects, 2);
        assert_eq!(info.protocol_version, 0x020F);
        assert_eq!(info.protected_mode_offset, 1536);
        assert_eq!(info.protected_mode_size, 4096 - 1536);
    }

    #[cfg(windows)]
    #[test]
    fn whpx_executes_real_x86_guest_and_captures_serial() {
        let caps = query_capabilities().expect("WHvGetCapability should succeed");
        assert!(
            caps.hypervisor_present,
            "WHPX must be enabled on this Windows 11 host"
        );

        // Real 16-bit x86 machine code payload:
        //   mov dx, 0x3F8
        //   for byte in b"AetherDroid WHPX OK\n":
        //       mov al, byte
        //       out dx, al
        //   hlt
        let msg = b"AetherDroid WHPX OK\n";
        let mut code = Vec::new();
        code.extend_from_slice(&[0xBA, 0xF8, 0x03]); // mov dx, 0x03F8
        for &b in msg {
            code.push(0xB0); // mov al, imm8
            code.push(b);
            code.push(0xEE); // out dx, al
        }
        code.push(0xF4); // hlt

        let mut vm = WhpxVm::create(1, 4).expect("create WHPX VM");
        vm.memory_mut().write_slice(0x1000, &code).unwrap();
        vm.setup_real_mode_vcpu0(0x1000).unwrap();

        let report = vm.run_vcpu0(256).expect("run vCPU 0");
        assert!(report.halted_cleanly, "guest should HLT cleanly");
        assert_eq!(report.serial_output, "AetherDroid WHPX OK\n");
        assert_eq!(report.vm_exits, (msg.len() + 1) as u64);
    }
}
