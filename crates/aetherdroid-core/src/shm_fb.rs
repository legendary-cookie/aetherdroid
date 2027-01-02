//! Hardened quad-buffered Win32 Named Shared Memory framebuffer transport (`AETHER_SHM_FB_NAME`, v2).
//!
//! Security & concurrency design (resolves all P0/P1 concurrency and spoofing hazards):
//! - **Per-slot seqlock + atomic reader reservation (`num_slots = 4`):**
//!   - Each slot owns an immutable-while-even 64-byte descriptor (`ShmSlotHeader`) carrying
//!     `slot_seq`, `readers` (active reader pin count), `width`, `height`, `stride`, `format`,
//!     `timestamp_us`, and `generation`.
//!   - The producer exclusively selects a non-active slot with `readers == 0`, transitions
//!     `slot_seq` from even -> odd (`Release`), writes pixels & per-slot metadata, transitions
//!     `slot_seq` odd -> even (`Release`), then publishes `active_slot` and `global_seq`.
//!   - Readers atomically increment `slot.readers` BEFORE checking `slot_seq` (with an RAII guard
//!     guaranteeing decrement), copy pixels while `readers > 0`, and re-verify `slot_seq` unchanged
//!     and even after `fence(Acquire)`. Concurrent overwrites and torn metadata are impossible.
//! - **Unpredictable per-launch kernel object names + exclusive creation + Owner-only DACL:**
//!   - Object names embed a 128-bit CSPRNG hex nonce (`Local\AetherDroidFB_<port>_<nonce>`).
//!   - Producer rejects `ERROR_ALREADY_EXISTS` (fail-closed against same-session squatting).
//!   - Producer applies an explicit Win32 SDDL Owner-only DACL (`D:P(A;;GA;;;OW)`).
//! - **Immutable cached geometry + producer liveness & shutdown signaling:**
//!   - Reader caches `slot_size`, `num_slots`, `generation`, and `producer_pid` at open time;
//!     checked arithmetic prevents overflow on untrusted headers; `shutdown_flag` or exited PID
//!     triggers immediate `ShmReadOutcome::Closed` for clean GUI/daemon fallback.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

pub const AETHER_SHM_MAGIC: u32 = 0x4145_4642; // 'AEFB'
pub const AETHER_SHM_VERSION: u32 = 2;
pub const AETHER_SHM_GLOBAL_HEADER_SIZE: usize = 64;
pub const AETHER_SHM_SLOT_HEADER_SIZE: usize = 64;
pub const AETHER_SHM_NUM_SLOTS: u32 = 4;
pub const AETHER_SHM_HEADER_TOTAL_SIZE: usize =
    AETHER_SHM_GLOBAL_HEADER_SIZE + (AETHER_SHM_NUM_SLOTS as usize) * AETHER_SHM_SLOT_HEADER_SIZE;
pub const AETHER_SHM_DEFAULT_SLOT_SIZE: usize = 2560 * 1440 * 4;
pub const AETHER_SHM_MAX_SLOT_SIZE: usize = 3840 * 2160 * 4; // 4K UHD RGBA8888 cap (33.18 MB/slot)
pub const AETHER_SHM_FORMAT_RGBA8888: u32 = 1;
pub const AETHER_SHM_FORMAT_BGRA8888: u32 = 2;
pub const AETHER_SHM_SLOT_FLAG_DIRTY_RECT: u32 = 1 << 0;

/// Pack a `(x, y, w, h)` dirty rectangle into a 64-bit `ShmSlotHeader.reserved` word.
#[inline]
pub const fn pack_dirty_rect(x: u16, y: u16, w: u16, h: u16) -> u64 {
    (x as u64) | ((y as u64) << 16) | ((w as u64) << 32) | ((h as u64) << 48)
}

/// Unpack a `(x, y, w, h)` dirty rectangle from `ShmSlotHeader.reserved`.
#[inline]
pub const fn unpack_dirty_rect(v: u64) -> (u16, u16, u16, u16) {
    (
        (v & 0xFFFF) as u16,
        ((v >> 16) & 0xFFFF) as u16,
        ((v >> 32) & 0xFFFF) as u16,
        ((v >> 48) & 0xFFFF) as u16,
    )
}

/// Compute required per-slot capacity (clamped to `[2560*1440*4, 3840*2160*4]`) so high-res displays
/// up to 4K never drop frames or silently freeze.
pub fn required_shm_slot_size(width: u32, height: u32) -> usize {
    let needed = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    needed.clamp(AETHER_SHM_DEFAULT_SLOT_SIZE, AETHER_SHM_MAX_SLOT_SIZE)
}

/// Canonical unpredictable per-launch Win32 shared-memory mapping name.
pub fn shm_mapping_name(console_port: u16, launch_nonce: &str) -> String {
    format!("Local\\AetherDroidFB_{console_port}_{launch_nonce}")
}

/// Canonical unpredictable per-launch Win32 auto-reset frame-ready event name.
pub fn shm_event_name(console_port: u16, launch_nonce: &str) -> String {
    format!("Local\\AetherDroidFBEvt_{console_port}_{launch_nonce}")
}

/// Snapshot metadata returned alongside a copied RGBA8888 frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShmFrameMeta {
    pub width: u32,
    pub height: u32,
    pub seq: u64,
    pub timestamp_us: u64,
    pub format: u32,
    pub generation: u64,
    pub dirty_rect: Option<(u16, u16, u16, u16)>,
}

/// Outcome of a single consumer wait/read attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShmReadOutcome {
    Frame(ShmFrameMeta),
    NoNewFrame,
    Closed,
}

#[repr(C)]
struct ShmGlobalHeader {
    magic: AtomicU32,
    version: AtomicU32,
    num_slots: AtomicU32,
    slot_size: AtomicU32,
    generation: AtomicU64,
    global_seq: AtomicU64,
    active_slot: AtomicU32,
    producer_pid: AtomicU32,
    shutdown_flag: AtomicU32,
    flags: AtomicU32,
    reserved: [AtomicU64; 2],
}

#[repr(C)]
struct ShmSlotHeader {
    slot_seq: AtomicU64,
    readers: AtomicU32,
    width: AtomicU32,
    height: AtomicU32,
    stride: AtomicU32,
    format: AtomicU32,
    flags: AtomicU32,
    timestamp_us: AtomicU64,
    generation: AtomicU64,
    /// Global publication sequence assigned to this slot's frame (P1-01).
    pub_global_seq: AtomicU64,
    reserved: AtomicU64,
}

const _: () = assert!(std::mem::size_of::<ShmGlobalHeader>() == AETHER_SHM_GLOBAL_HEADER_SIZE);
const _: () = assert!(std::mem::size_of::<ShmSlotHeader>() == AETHER_SHM_SLOT_HEADER_SIZE);

#[cfg(windows)]
#[allow(clippy::upper_case_acronyms)]
mod win32 {
    use std::ffi::c_void;

    pub type HANDLE = *mut c_void;
    pub const INVALID_HANDLE_VALUE: HANDLE = (-1isize) as HANDLE;
    pub const PAGE_READWRITE: u32 = 0x04;
    pub const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
    pub const SYNCHRONIZE: u32 = 0x0010_0000;
    pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    pub const STILL_ACTIVE: u32 = 259;
    pub const ERROR_ALREADY_EXISTS: i32 = 183;
    pub const SDDL_REVISION_1: u32 = 1;

    #[repr(C)]
    pub struct SECURITY_ATTRIBUTES {
        pub n_length: u32,
        pub lp_security_descriptor: *mut c_void,
        pub b_inherit_handle: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateFileMappingA(
            hfile: HANDLE,
            attrs: *const SECURITY_ATTRIBUTES,
            protect: u32,
            max_high: u32,
            max_low: u32,
            name: *const u8,
        ) -> HANDLE;
        pub fn OpenFileMappingA(access: u32, inherit: i32, name: *const u8) -> HANDLE;
        pub fn MapViewOfFile(
            mapping: HANDLE,
            access: u32,
            offset_high: u32,
            offset_low: u32,
            bytes: usize,
        ) -> *mut c_void;
        pub fn UnmapViewOfFile(base: *const c_void) -> i32;
        pub fn CloseHandle(h: HANDLE) -> i32;
        pub fn CreateEventA(
            attrs: *const SECURITY_ATTRIBUTES,
            manual_reset: i32,
            initial_state: i32,
            name: *const u8,
        ) -> HANDLE;
        pub fn OpenEventA(access: u32, inherit: i32, name: *const u8) -> HANDLE;
        pub fn SetEvent(h: HANDLE) -> i32;
        pub fn WaitForSingleObject(h: HANDLE, timeout_ms: u32) -> u32;
        pub fn GetLastError() -> i32;
        pub fn GetCurrentProcessId() -> u32;
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> HANDLE;
        pub fn GetExitCodeProcess(proc_h: HANDLE, exit_code: *mut u32) -> i32;
        pub fn QueryPerformanceCounter(counter: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(freq: *mut i64) -> i32;
        pub fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    extern "system" {
        pub fn ConvertStringSecurityDescriptorToSecurityDescriptorA(
            string_sd: *const u8,
            revision: u32,
            sd: *mut *mut c_void,
            sd_size: *mut u32,
        ) -> i32;
    }

    /// Owner-only security descriptor (`D:P(A;;GA;;;OW)`) preventing access by non-owner accounts.
    pub struct OwnerOnlySecurity {
        sd: *mut c_void,
        pub attrs: SECURITY_ATTRIBUTES,
    }

    impl OwnerOnlySecurity {
        pub fn new() -> Option<Self> {
            let mut sd: *mut c_void = std::ptr::null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorA(
                    c"D:P(A;;GA;;;OW)".as_ptr().cast::<u8>(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || sd.is_null() {
                return None;
            }
            Some(Self {
                sd,
                attrs: SECURITY_ATTRIBUTES {
                    n_length: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lp_security_descriptor: sd,
                    b_inherit_handle: 0,
                },
            })
        }
    }

    impl Drop for OwnerOnlySecurity {
        fn drop(&mut self) {
            if !self.sd.is_null() {
                unsafe {
                    LocalFree(self.sd);
                }
            }
        }
    }

    /// Overflow-safe QPC conversion to monotonic host microseconds.
    pub fn qpc_now_us() -> u64 {
        let mut freq: i64 = 0;
        let mut now: i64 = 0;
        unsafe {
            QueryPerformanceFrequency(&mut freq);
            QueryPerformanceCounter(&mut now);
        }
        if freq <= 0 || now <= 0 {
            return 0;
        }
        let n = now as u64;
        let f = freq as u64;
        let secs = n / f;
        let rem = n % f;
        secs.saturating_mul(1_000_000)
            .saturating_add((rem as u128 * 1_000_000u128 / f as u128) as u64)
    }

    /// Verify a Windows PID is still alive (returns false if PID is 0 or process exited).
    pub fn is_pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE
        }
    }
}

/// Host QPC monotonic microseconds matching `aether-vm-x86_64.exe`'s SHM frame `timestamp_us`.
#[cfg(windows)]
pub fn shm_qpc_now_us() -> u64 {
    win32::qpc_now_us()
}

#[cfg(not(windows))]
pub fn shm_qpc_now_us() -> u64 {
    0
}

#[cfg(windows)]
struct ReaderPin<'a>(&'a AtomicU32);

#[cfg(windows)]
impl Drop for ReaderPin<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Lock-free, tear-proof consumer of `aether-vm-x86_64.exe`'s quad-buffered Win32 SHM framebuffer.
/// Requires read/write access on the mapping ONLY to atomically increment/decrement per-slot `readers`.
#[cfg(windows)]
pub struct AetherShmReader {
    mapping: win32::HANDLE,
    event: win32::HANDLE,
    ptr: *mut u8,
    mapped_len: usize,
    cached_num_slots: usize,
    cached_slot_size: usize,
    cached_generation: u64,
    cached_producer_pid: u32,
    last_global_seq: u64,
    last_rejected_gseq: u64,
    last_width: u32,
    last_height: u32,
}

#[cfg(windows)]
unsafe impl Send for AetherShmReader {}

#[cfg(windows)]
impl AetherShmReader {
    /// Open an existing v2 shared-memory framebuffer section created by `aether-vm-x86_64.exe`.
    pub fn open(mapping_name: &str, event_name: &str) -> std::io::Result<Self> {
        Self::open_for_pid(mapping_name, event_name, None)
    }

    /// Open an existing v2 shared-memory framebuffer section and optionally enforce exact expected producer PID (P1-02).
    pub fn open_for_pid(
        mapping_name: &str,
        event_name: &str,
        expected_pid: Option<u32>,
    ) -> std::io::Result<Self> {
        if mapping_name.contains('\0') || event_name.contains('\0') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "SHM object names must not contain NUL bytes",
            ));
        }
        let mut m_cstr = mapping_name.as_bytes().to_vec();
        m_cstr.push(0);
        let mut e_cstr = event_name.as_bytes().to_vec();
        e_cstr.push(0);

        unsafe {
            // Read-write mapping needed so reader can atomically pin `slot.readers` (prevents producer overwrite).
            let mapping = win32::OpenFileMappingA(win32::FILE_MAP_ALL_ACCESS, 0, m_cstr.as_ptr());
            if mapping.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let hdr_ptr = win32::MapViewOfFile(
                mapping,
                win32::FILE_MAP_ALL_ACCESS,
                0,
                0,
                AETHER_SHM_GLOBAL_HEADER_SIZE,
            ) as *mut u8;
            if hdr_ptr.is_null() {
                let err = std::io::Error::last_os_error();
                win32::CloseHandle(mapping);
                return Err(err);
            }
            let hdr = &*(hdr_ptr as *const ShmGlobalHeader);
            let magic = hdr.magic.load(Ordering::Acquire);
            let version = hdr.version.load(Ordering::Acquire);
            let num_slots = hdr.num_slots.load(Ordering::Acquire) as usize;
            let slot_size = hdr.slot_size.load(Ordering::Acquire) as usize;
            let generation = hdr.generation.load(Ordering::Acquire);
            let producer_pid = hdr.producer_pid.load(Ordering::Acquire);
            let shutdown = hdr.shutdown_flag.load(Ordering::Acquire);
            win32::UnmapViewOfFile(hdr_ptr as *const std::ffi::c_void);

            if let Some(exp) = expected_pid {
                if producer_pid != exp {
                    win32::CloseHandle(mapping);
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "SHM producer PID mismatch: expected {exp}, header reports {producer_pid}"
                        ),
                    ));
                }
            }

            if magic != AETHER_SHM_MAGIC
                || version != AETHER_SHM_VERSION
                || num_slots != (AETHER_SHM_NUM_SLOTS as usize)
                || slot_size == 0
                || slot_size > AETHER_SHM_MAX_SLOT_SIZE
                || generation == 0
                || producer_pid == 0
                || shutdown != 0
            {
                win32::CloseHandle(mapping);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "invalid or closed AetherDroid SHM v2 header (magic=0x{magic:08X}, ver={version}, slots={num_slots}, slot_size={slot_size}, shutdown={shutdown})"
                    ),
                ));
            }
            if !win32::is_pid_alive(producer_pid) {
                win32::CloseHandle(mapping);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    format!("SHM producer PID {producer_pid} is no longer running"),
                ));
            }
            let total_len = slot_size
                .checked_mul(num_slots)
                .and_then(|slots_bytes| AETHER_SHM_HEADER_TOTAL_SIZE.checked_add(slots_bytes))
                .ok_or_else(|| {
                    win32::CloseHandle(mapping);
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "SHM size overflow")
                })?;

            let ptr = win32::MapViewOfFile(mapping, win32::FILE_MAP_ALL_ACCESS, 0, 0, total_len)
                as *mut u8;
            if ptr.is_null() {
                let err = std::io::Error::last_os_error();
                win32::CloseHandle(mapping);
                return Err(err);
            }
            let event = win32::OpenEventA(win32::SYNCHRONIZE, 0, e_cstr.as_ptr());
            Ok(Self {
                mapping,
                event,
                ptr,
                mapped_len: total_len,
                cached_num_slots: num_slots,
                cached_slot_size: slot_size,
                cached_generation: generation,
                cached_producer_pid: producer_pid,
                last_global_seq: 0,
                last_rejected_gseq: 0,
                last_width: 0,
                last_height: 0,
            })
        }
    }

    /// Check whether the SHM producer is still alive and matching this reader's generation.
    pub fn is_producer_alive(&self) -> bool {
        let hdr = unsafe { &*(self.ptr as *const ShmGlobalHeader) };
        if hdr.shutdown_flag.load(Ordering::Acquire) != 0 {
            return false;
        }
        if hdr.generation.load(Ordering::Acquire) != self.cached_generation {
            return false;
        }
        win32::is_pid_alive(self.cached_producer_pid)
    }

    /// Wait up to `timeout` for a new tear-proof frame. Returns `ShmReadOutcome::Closed`
    /// immediately if the producer shut down, exited, or restarted with a new generation.
    pub fn wait_and_read_outcome(
        &mut self,
        dst: &mut Vec<u8>,
        timeout: Duration,
    ) -> ShmReadOutcome {
        let hdr = unsafe { &*(self.ptr as *const ShmGlobalHeader) };
        if hdr.shutdown_flag.load(Ordering::Acquire) != 0
            || hdr.generation.load(Ordering::Acquire) != self.cached_generation
        {
            return ShmReadOutcome::Closed;
        }
        let mut gseq = hdr.global_seq.load(Ordering::Acquire);
        if gseq <= self.last_global_seq || gseq == self.last_rejected_gseq {
            if !self.event.is_null() {
                // Clamp strictly below `u32::MAX` (`INFINITE`) so a dead producer never blocks forever.
                let ms = timeout.as_millis().min((u32::MAX - 1) as u128) as u32;
                unsafe {
                    win32::WaitForSingleObject(self.event, ms);
                }
            } else {
                std::thread::sleep(timeout.min(Duration::from_millis(4)));
            }
            if hdr.shutdown_flag.load(Ordering::Acquire) != 0
                || hdr.generation.load(Ordering::Acquire) != self.cached_generation
            {
                return ShmReadOutcome::Closed;
            }
            gseq = hdr.global_seq.load(Ordering::Acquire);
            if gseq <= self.last_global_seq || gseq == self.last_rejected_gseq {
                if !win32::is_pid_alive(self.cached_producer_pid) {
                    return ShmReadOutcome::Closed;
                }
                return ShmReadOutcome::NoNewFrame;
            }
        }

        // Retry up to 4 times if the producer was transitioning the chosen slot right before our pin.
        for _attempt in 0..4 {
            let slot_idx = hdr.active_slot.load(Ordering::Acquire) as usize;
            if slot_idx >= self.cached_num_slots {
                self.last_rejected_gseq = gseq;
                return ShmReadOutcome::NoNewFrame;
            }
            let slot_hdr_off =
                AETHER_SHM_GLOBAL_HEADER_SIZE + slot_idx * AETHER_SHM_SLOT_HEADER_SIZE;
            let slot = unsafe { &*(self.ptr.add(slot_hdr_off) as *const ShmSlotHeader) };

            // Atomically reserve this slot BEFORE checking slot_seq so producer will not reclaim it,
            // paired with a SeqCst Dekker fence matching the producer's odd-seq + SeqCst handshake.
            slot.readers.fetch_add(1, Ordering::AcqRel);
            std::sync::atomic::fence(Ordering::SeqCst);
            let _pin = ReaderPin(&slot.readers);

            let s1 = slot.slot_seq.load(Ordering::Acquire);
            if s1 == 0 || (s1 & 1) == 1 {
                // Producer had already entered write critical section before our pin; retry active_slot.
                continue;
            }
            let width = slot.width.load(Ordering::Acquire);
            let height = slot.height.load(Ordering::Acquire);
            let stride = slot.stride.load(Ordering::Acquire);
            let format = slot.format.load(Ordering::Acquire);
            let sflags = slot.flags.load(Ordering::Acquire);
            let sreserved = slot.reserved.load(Ordering::Acquire);
            let timestamp_us = slot.timestamp_us.load(Ordering::Acquire);
            let slot_gen = slot.generation.load(Ordering::Acquire);
            let pub_global_seq = slot.pub_global_seq.load(Ordering::Acquire);

            // Strictly enforce monotonic publication sequence BEFORE copying pixels (P1-08):
            // If producer updated `active_slot` before `global_seq`, or slot carries a zero /
            // duplicate / regressive sequence, never emit a duplicate or older `Frame`.
            let ack_seq = if pub_global_seq > 0 {
                pub_global_seq
            } else {
                gseq
            };
            if ack_seq == 0 || ack_seq <= self.last_global_seq {
                let s_chk = slot.slot_seq.load(Ordering::Acquire);
                if s_chk != s1 {
                    continue;
                }
                self.last_rejected_gseq = gseq;
                return ShmReadOutcome::NoNewFrame;
            }

            if slot_gen != self.cached_generation
                || (format != AETHER_SHM_FORMAT_RGBA8888 && format != AETHER_SHM_FORMAT_BGRA8888)
            {
                continue;
            }
            let Some(row_bytes) = (width as usize).checked_mul(4) else {
                continue;
            };
            let stride_usize = stride as usize;
            let Some(total_src_bytes) = stride_usize.checked_mul(height as usize) else {
                continue;
            };
            let Some(expected_dst) = row_bytes.checked_mul(height as usize) else {
                continue;
            };
            if width == 0
                || height == 0
                || stride_usize < row_bytes
                || total_src_bytes > self.cached_slot_size
            {
                continue;
            }
            let Some(byte_off) = slot_idx
                .checked_mul(self.cached_slot_size)
                .and_then(|o| AETHER_SHM_HEADER_TOTAL_SIZE.checked_add(o))
            else {
                continue;
            };
            if byte_off
                .checked_add(total_src_bytes)
                .is_none_or(|end| end > self.mapped_len)
            {
                continue;
            }

            let dirty_rect = if (sflags & AETHER_SHM_SLOT_FLAG_DIRTY_RECT) != 0 {
                let (dx, dy, dw, dh) = unpack_dirty_rect(sreserved);
                if dw > 0
                    && dh > 0
                    && (dx as u32).saturating_add(dw as u32) <= width
                    && (dy as u32).saturating_add(dh as u32) <= height
                {
                    Some((dx, dy, dw, dh))
                } else {
                    None
                }
            } else {
                None
            };
            let partial_rows = if dst.len() == expected_dst
                && self.last_global_seq > 0
                && ack_seq == self.last_global_seq.saturating_add(1)
                && self.last_width == width
                && self.last_height == height
            {
                dirty_rect.map(|(_, dy, _, dh)| (dy as usize, (dy as usize) + (dh as usize)))
            } else {
                None
            };
            if dst.len() != expected_dst {
                dst.resize(expected_dst, 0);
            }
            unsafe {
                if let Some((y_start, y_end)) = partial_rows {
                    for row in y_start..y_end {
                        std::ptr::copy_nonoverlapping(
                            self.ptr.add(byte_off + row * stride_usize),
                            dst.as_mut_ptr().add(row * row_bytes),
                            row_bytes,
                        );
                    }
                } else if stride_usize == row_bytes {
                    std::ptr::copy_nonoverlapping(
                        self.ptr.add(byte_off),
                        dst.as_mut_ptr(),
                        expected_dst,
                    );
                } else {
                    for row in 0..(height as usize) {
                        std::ptr::copy_nonoverlapping(
                            self.ptr.add(byte_off + row * stride_usize),
                            dst.as_mut_ptr().add(row * row_bytes),
                            row_bytes,
                        );
                    }
                }
            }
            std::sync::atomic::fence(Ordering::Acquire);
            let s2 = slot.slot_seq.load(Ordering::Acquire);
            if s1 == s2 && (s2 & 1) == 0 {
                drop(_pin);
                if format == AETHER_SHM_FORMAT_BGRA8888 {
                    if let Some((y_start, y_end)) = partial_rows {
                        let start_byte = y_start * row_bytes;
                        let end_byte = y_end * row_bytes;
                        for px in dst[start_byte..end_byte].chunks_exact_mut(4) {
                            px.swap(0, 2);
                        }
                    } else {
                        for px in dst.chunks_exact_mut(4) {
                            px.swap(0, 2);
                        }
                    }
                }
                // Acknowledge only the exact publication sequence belonging to THIS slot so a
                // newer frame published during our copy is never skipped, and strictly reject
                // zero / duplicate / regressive sequences before returning `Frame` (P1-08).
                if ack_seq == 0 || ack_seq <= self.last_global_seq {
                    self.last_rejected_gseq = gseq;
                    return ShmReadOutcome::NoNewFrame;
                }
                self.last_global_seq = ack_seq;
                self.last_rejected_gseq = 0;
                self.last_width = width;
                self.last_height = height;
                return ShmReadOutcome::Frame(ShmFrameMeta {
                    width,
                    height,
                    seq: ack_seq,
                    timestamp_us,
                    format: AETHER_SHM_FORMAT_RGBA8888,
                    generation: slot_gen,
                    dirty_rect,
                });
            }
        }
        self.last_rejected_gseq = gseq;
        ShmReadOutcome::NoNewFrame
    }

    /// Convenience wrapper returning `Option<ShmFrameMeta>` when callers only need a single frame.
    pub fn wait_and_read_rgba(
        &mut self,
        dst: &mut Vec<u8>,
        timeout: Duration,
    ) -> Option<ShmFrameMeta> {
        match self.wait_and_read_outcome(dst, timeout) {
            ShmReadOutcome::Frame(meta) => Some(meta),
            ShmReadOutcome::NoNewFrame | ShmReadOutcome::Closed => None,
        }
    }
}

#[cfg(windows)]
impl Drop for AetherShmReader {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                win32::UnmapViewOfFile(self.ptr as *const std::ffi::c_void);
            }
            if !self.event.is_null() {
                win32::CloseHandle(self.event);
            }
            if !self.mapping.is_null() {
                win32::CloseHandle(self.mapping);
            }
        }
    }
}

/// Hardened exclusive SHM v2 producer (used for Rust tests and native producers).
#[cfg(windows)]
pub struct AetherShmWriter {
    mapping: win32::HANDLE,
    event: win32::HANDLE,
    ptr: *mut u8,
    slot_size: usize,
    num_slots: u32,
    generation: u64,
    next_cursor: usize,
    stale_pin_since: [Option<std::time::Instant>; AETHER_SHM_NUM_SLOTS as usize],
    force_full: bool,
}

#[cfg(windows)]
unsafe impl Send for AetherShmWriter {}

#[cfg(windows)]
impl AetherShmWriter {
    /// Exclusively create a new Owner-only DACL SHM v2 section. Fails closed if already exists.
    pub fn create(mapping_name: &str, event_name: &str, slot_size: usize) -> std::io::Result<Self> {
        if slot_size == 0 || slot_size > AETHER_SHM_MAX_SLOT_SIZE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("slot_size {slot_size} out of bounds (1..={AETHER_SHM_MAX_SLOT_SIZE})"),
            ));
        }
        if mapping_name.contains('\0') || event_name.contains('\0') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "SHM names must not contain NUL bytes",
            ));
        }
        let num_slots = AETHER_SHM_NUM_SLOTS;
        let total_len = slot_size
            .checked_mul(num_slots as usize)
            .and_then(|s| AETHER_SHM_HEADER_TOTAL_SIZE.checked_add(s))
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "SHM total_len overflow")
            })?;
        let mut m_cstr = mapping_name.as_bytes().to_vec();
        m_cstr.push(0);
        let mut e_cstr = event_name.as_bytes().to_vec();
        e_cstr.push(0);

        // Fail closed if explicit Owner-only DACL construction fails (P1-02).
        let sec = win32::OwnerOnlySecurity::new().ok_or_else(|| {
            std::io::Error::other("failed to construct owner-only SDDL security descriptor")
        })?;
        let sa_ptr = &sec.attrs as *const win32::SECURITY_ATTRIBUTES;

        unsafe {
            let mapping = win32::CreateFileMappingA(
                win32::INVALID_HANDLE_VALUE,
                sa_ptr,
                win32::PAGE_READWRITE,
                ((total_len as u64) >> 32) as u32,
                (total_len as u64 & 0xFFFF_FFFF) as u32,
                m_cstr.as_ptr(),
            );
            if mapping.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            if win32::GetLastError() == win32::ERROR_ALREADY_EXISTS {
                win32::CloseHandle(mapping);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("SHM mapping `{mapping_name}` already exists"),
                ));
            }
            let ptr = win32::MapViewOfFile(mapping, win32::FILE_MAP_ALL_ACCESS, 0, 0, total_len)
                as *mut u8;
            if ptr.is_null() {
                let err = std::io::Error::last_os_error();
                win32::CloseHandle(mapping);
                return Err(err);
            }
            let event = win32::CreateEventA(sa_ptr, 0, 0, e_cstr.as_ptr());
            if event.is_null() {
                let err = std::io::Error::last_os_error();
                win32::UnmapViewOfFile(ptr as *const std::ffi::c_void);
                win32::CloseHandle(mapping);
                return Err(err);
            }
            if win32::GetLastError() == win32::ERROR_ALREADY_EXISTS {
                win32::CloseHandle(event);
                win32::UnmapViewOfFile(ptr as *const std::ffi::c_void);
                win32::CloseHandle(mapping);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("SHM event `{event_name}` already exists"),
                ));
            }

            // Zero entire header region cleanly before publishing magic with Release.
            std::ptr::write_bytes(ptr, 0, AETHER_SHM_HEADER_TOTAL_SIZE);
            let generation = win32::qpc_now_us().max(1);
            let hdr = &*(ptr as *const ShmGlobalHeader);
            hdr.version.store(AETHER_SHM_VERSION, Ordering::Relaxed);
            hdr.num_slots.store(num_slots, Ordering::Relaxed);
            hdr.slot_size.store(slot_size as u32, Ordering::Relaxed);
            hdr.generation.store(generation, Ordering::Relaxed);
            hdr.global_seq.store(0, Ordering::Relaxed);
            hdr.active_slot.store(0, Ordering::Relaxed);
            hdr.producer_pid
                .store(win32::GetCurrentProcessId(), Ordering::Relaxed);
            hdr.shutdown_flag.store(0, Ordering::Relaxed);
            hdr.flags.store(0, Ordering::Relaxed);
            hdr.magic.store(AETHER_SHM_MAGIC, Ordering::Release);

            Ok(Self {
                mapping,
                event,
                ptr,
                slot_size,
                num_slots,
                generation,
                next_cursor: 0,
                stale_pin_since: [None; AETHER_SHM_NUM_SLOTS as usize],
                force_full: false,
            })
        }
    }

    /// Publish a frame into an unpinned non-active slot guarded by per-slot seqlock.
    pub fn publish_frame(
        &mut self,
        width: u32,
        height: u32,
        format: u32,
        rgba: &[u8],
        timestamp_us: u64,
    ) -> bool {
        self.publish_frame_dirty(width, height, format, rgba, timestamp_us, None)
    }

    /// Publish a frame with an optional dirty rectangle `(x, y, w, h)` packed into
    /// `ShmSlotHeader.reserved` (`AETHER_SHM_SLOT_FLAG_DIRTY_RECT`). Invalid or out-of-bounds
    /// rectangles (and any frame following a dropped publish) fail closed to a full-frame update.
    pub fn publish_frame_dirty(
        &mut self,
        width: u32,
        height: u32,
        format: u32,
        rgba: &[u8],
        timestamp_us: u64,
        dirty_rect: Option<(u16, u16, u16, u16)>,
    ) -> bool {
        const STALE_PIN_TIMEOUT: Duration = Duration::from_millis(250);
        if format != AETHER_SHM_FORMAT_RGBA8888 && format != AETHER_SHM_FORMAT_BGRA8888 {
            self.force_full = true;
            return false;
        }
        let Some(stride) = width.checked_mul(4) else {
            self.force_full = true;
            return false;
        };
        let Some(expected) = (stride as usize).checked_mul(height as usize) else {
            self.force_full = true;
            return false;
        };
        if expected == 0 || expected > self.slot_size || rgba.len() < expected {
            self.force_full = true;
            return false;
        }

        let hdr = unsafe { &*(self.ptr as *const ShmGlobalHeader) };
        let active = hdr.active_slot.load(Ordering::Relaxed) as usize;
        let has_published = hdr.global_seq.load(Ordering::Relaxed) > 0;
        let n = self.num_slots as usize;
        let now = std::time::Instant::now();

        // Pick a slot that is NOT currently active (once published) AND has zero pinned readers
        // (reclaiming stale leaked pins held >250ms via compare_exchange + seqlock bump).
        let mut chosen = None;
        for step in 0..n {
            let cand = (self.next_cursor + step) % n;
            if has_published && cand == active {
                continue;
            }
            let sh_off = AETHER_SHM_GLOBAL_HEADER_SIZE + cand * AETHER_SHM_SLOT_HEADER_SIZE;
            let sh = unsafe { &*(self.ptr.add(sh_off) as *const ShmSlotHeader) };
            let readers = sh.readers.load(Ordering::Acquire);
            if readers == 0 {
                self.stale_pin_since[cand] = None;
                chosen = Some(cand);
                break;
            }
            let first_seen = *self.stale_pin_since[cand].get_or_insert(now);
            if now.saturating_duration_since(first_seen) >= STALE_PIN_TIMEOUT
                && sh
                    .readers
                    .compare_exchange(readers, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let cur_seq = sh.slot_seq.load(Ordering::Relaxed);
                let bumped = if (cur_seq & 1) == 0 {
                    cur_seq.wrapping_add(2)
                } else {
                    cur_seq.wrapping_add(1)
                };
                sh.slot_seq.store(bumped, Ordering::Release);
                self.stale_pin_since[cand] = None;
                eprintln!(
                    "[aetherdroid-core::shm_fb] WARN reclaimed stale reader pin on slot {cand} (leaked readers={readers}) after >250ms"
                );
                chosen = Some(cand);
                break;
            }
        }
        let Some(slot_idx) = chosen else {
            self.force_full = true;
            return false;
        };
        self.next_cursor = (slot_idx + 1) % n;

        let sh_off = AETHER_SHM_GLOBAL_HEADER_SIZE + slot_idx * AETHER_SHM_SLOT_HEADER_SIZE;
        let slot = unsafe { &*(self.ptr.add(sh_off) as *const ShmSlotHeader) };
        let cur_seq = slot.slot_seq.load(Ordering::Relaxed);
        let odd_seq = if (cur_seq & 1) == 0 {
            cur_seq + 1
        } else {
            cur_seq + 2
        };
        // Mark slot as actively mutating (odd), then re-check readers == 0 to close pin race.
        slot.slot_seq.store(odd_seq, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::SeqCst);
        if slot.readers.load(Ordering::Acquire) != 0 {
            slot.slot_seq.store(odd_seq + 1, Ordering::Release);
            self.force_full = true;
            return false;
        }

        let data_off = AETHER_SHM_HEADER_TOTAL_SIZE + slot_idx * self.slot_size;
        unsafe {
            std::ptr::copy_nonoverlapping(rgba.as_ptr(), self.ptr.add(data_off), expected);
        }
        let next_global = hdr.global_seq.load(Ordering::Relaxed) + 1;
        slot.width.store(width, Ordering::Relaxed);
        slot.height.store(height, Ordering::Relaxed);
        slot.stride.store(stride, Ordering::Relaxed);
        slot.format.store(format, Ordering::Relaxed);
        let effective_dirty = if self.force_full { None } else { dirty_rect };
        if let Some((dx, dy, dw, dh)) = effective_dirty.filter(|&(dx, dy, dw, dh)| {
            dw > 0
                && dh > 0
                && (dx as u32).saturating_add(dw as u32) <= width
                && (dy as u32).saturating_add(dh as u32) <= height
        }) {
            slot.flags
                .store(AETHER_SHM_SLOT_FLAG_DIRTY_RECT, Ordering::Relaxed);
            slot.reserved
                .store(pack_dirty_rect(dx, dy, dw, dh), Ordering::Relaxed);
        } else {
            slot.flags.store(0, Ordering::Relaxed);
            slot.reserved.store(0, Ordering::Relaxed);
        }
        slot.timestamp_us.store(timestamp_us, Ordering::Relaxed);
        slot.generation.store(self.generation, Ordering::Relaxed);
        slot.pub_global_seq.store(next_global, Ordering::Relaxed);
        // Publish immutable slot (even sequence) before updating global active_slot & global_seq.
        slot.slot_seq.store(odd_seq + 1, Ordering::Release);

        hdr.active_slot.store(slot_idx as u32, Ordering::Release);
        hdr.global_seq.store(next_global, Ordering::Release);
        self.force_full = false;
        if !self.event.is_null() {
            unsafe {
                win32::SetEvent(self.event);
            }
        }
        true
    }

    /// Explicitly signal producer shutdown to wake & close all attached readers cleanly.
    pub fn signal_shutdown(&mut self) {
        if !self.ptr.is_null() {
            let hdr = unsafe { &*(self.ptr as *const ShmGlobalHeader) };
            hdr.shutdown_flag.store(1, Ordering::Release);
            if !self.event.is_null() {
                unsafe {
                    win32::SetEvent(self.event);
                }
            }
        }
    }
}

#[cfg(windows)]
impl Drop for AetherShmWriter {
    fn drop(&mut self) {
        self.signal_shutdown();
        unsafe {
            if !self.ptr.is_null() {
                win32::UnmapViewOfFile(self.ptr as *const std::ffi::c_void);
            }
            if !self.event.is_null() {
                win32::CloseHandle(self.event);
            }
            if !self.mapping.is_null() {
                win32::CloseHandle(self.mapping);
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering as AO},
        Arc,
    };

    fn unique_names(label: &str) -> (String, String) {
        let nonce = format!("{}_{}", std::process::id(), shm_qpc_now_us());
        (
            format!("Local\\AetherFB_T_{label}_{nonce}"),
            format!("Local\\AetherFBEvt_T_{label}_{nonce}"),
        )
    }

    #[test]
    fn quad_buffered_shm_roundtrip_swizzle_rotation_and_shutdown() {
        let (m_name, e_name) = unique_names("roundtrip");
        let mut writer = AetherShmWriter::create(&m_name, &e_name, 64 * 64 * 4).unwrap();
        let mut reader = AetherShmReader::open(&m_name, &e_name).unwrap();

        // Exclusive creation must reject duplicate mapping names (P0-03).
        assert!(AetherShmWriter::create(&m_name, &e_name, 64 * 64 * 4).is_err());

        // Frame 1: RGBA8888 landscape 4x2
        let frame1 = [0x11, 0x22, 0x33, 0xFF].repeat(8);
        assert!(writer.publish_frame(4, 2, AETHER_SHM_FORMAT_RGBA8888, &frame1, 12345));
        let mut buf = Vec::new();
        let meta = reader
            .wait_and_read_rgba(&mut buf, Duration::from_millis(50))
            .expect("should read frame 1");
        assert_eq!(
            (meta.width, meta.height, meta.seq, meta.timestamp_us),
            (4, 2, 1, 12345)
        );
        assert_eq!(buf, frame1);

        // Frame 2: BGRA8888 rotated portrait 2x4
        let bgra = [0x33, 0x22, 0x11, 0xFF].repeat(8);
        assert!(writer.publish_frame(2, 4, AETHER_SHM_FORMAT_BGRA8888, &bgra, 99999));
        let meta2 = reader
            .wait_and_read_rgba(&mut buf, Duration::from_millis(50))
            .expect("should read frame 2");
        assert_eq!((meta2.width, meta2.height, meta2.seq), (2, 4, 2));
        assert_eq!(buf, [0x11, 0x22, 0x33, 0xFF].repeat(8));

        // Shutdown signals immediate Closed outcome (P1-04).
        drop(writer);
        assert_eq!(
            reader.wait_and_read_outcome(&mut buf, Duration::from_millis(50)),
            ShmReadOutcome::Closed
        );
    }

    #[test]
    fn concurrent_writer_and_two_readers_never_observe_torn_frames() {
        let (m_name, e_name) = unique_names("concurrent");
        let slot_bytes = 32 * 32 * 4;
        let mut writer = AetherShmWriter::create(&m_name, &e_name, slot_bytes).unwrap();
        let stop = Arc::new(AtomicBool::new(false));

        let spawn_reader = |slow: bool| {
            let m = m_name.clone();
            let e = e_name.clone();
            let st = stop.clone();
            std::thread::spawn(move || {
                let mut reader = AetherShmReader::open(&m, &e).unwrap();
                let mut buf = Vec::new();
                let mut seen = 0u64;
                while !st.load(AO::Relaxed) {
                    match reader.wait_and_read_outcome(&mut buf, Duration::from_millis(20)) {
                        ShmReadOutcome::Frame(meta) => {
                            // Every pixel in a published frame carries the exact same solid color tag!
                            assert!(!buf.is_empty());
                            let tag = buf[0];
                            assert!(
                                buf.chunks_exact(4).all(|px| px == [tag, tag, tag, 0xFF]),
                                "torn frame detected on seq={} (expected uniform byte 0x{tag:02X})",
                                meta.seq
                            );
                            seen += 1;
                            if slow {
                                std::thread::sleep(Duration::from_millis(2));
                            }
                        }
                        ShmReadOutcome::Closed => break,
                        ShmReadOutcome::NoNewFrame => {}
                    }
                }
                seen
            })
        };

        let r1 = spawn_reader(false);
        let r2 = spawn_reader(true);

        let mut published = 0u32;
        for i in 1u8..=220 {
            let (w, h) = if i % 2 == 0 { (16, 8) } else { (8, 16) };
            let px = [i, i, i, 0xFF].repeat((w * h) as usize);
            assert!(
                writer.publish_frame(w, h, AETHER_SHM_FORMAT_RGBA8888, &px, i as u64 * 100),
                "quad-buffered writer with 2 readers must always find an unpinned slot (frame {i})"
            );
            published += 1;
            std::thread::sleep(Duration::from_micros(300));
        }
        assert_eq!(published, 220);
        std::thread::sleep(Duration::from_millis(20));
        writer.signal_shutdown();
        stop.store(true, AO::Relaxed);
        let c1 = r1.join().unwrap();
        let c2 = r2.join().unwrap();
        assert!(
            c1 > 10 && c2 > 5,
            "expected readers to observe frames (c1={c1}, c2={c2})"
        );
    }

    #[test]
    fn reader_acknowledges_slot_pub_seq_and_binds_producer_pid() {
        let (m_name, e_name) = unique_names("pubseq");
        let slot_bytes = 16 * 16 * 4;
        let mut writer = AetherShmWriter::create(&m_name, &e_name, slot_bytes).unwrap();
        // Wrong expected PID must fail closed (P1-02).
        let my_pid = std::process::id();
        let wrong_pid = my_pid.wrapping_add(1).max(1);
        assert!(AetherShmReader::open_for_pid(&m_name, &e_name, Some(wrong_pid)).is_err());
        let mut reader = AetherShmReader::open_for_pid(&m_name, &e_name, Some(my_pid)).unwrap();

        let f1 = [0xAA, 0xAA, 0xAA, 0xFF].repeat(4);
        assert!(writer.publish_frame(2, 2, AETHER_SHM_FORMAT_RGBA8888, &f1, 10));
        let mut buf = Vec::new();
        let m1 = reader
            .wait_and_read_rgba(&mut buf, Duration::from_millis(50))
            .unwrap();
        assert_eq!(m1.seq, 1);
        assert_eq!(buf, f1);

        // Publish frames 2 and 3 rapidly; reader must observe seq 3 and exact final pixels.
        let f2 = [0xBB, 0xBB, 0xBB, 0xFF].repeat(4);
        let f3 = [0xCC, 0xCC, 0xCC, 0xFF].repeat(4);
        assert!(writer.publish_frame(2, 2, AETHER_SHM_FORMAT_RGBA8888, &f2, 20));
        assert!(writer.publish_frame(2, 2, AETHER_SHM_FORMAT_RGBA8888, &f3, 30));
        let m3 = reader
            .wait_and_read_rgba(&mut buf, Duration::from_millis(50))
            .unwrap();
        assert_eq!(m3.seq, 3);
        assert_eq!(buf, f3);
    }

    /// Deterministic regression test for P1-08:
    /// Pauses producer publication right between storing `active_slot` and storing `global_seq`,
    /// proving the reader NEVER returns a duplicate or regressive `Frame` sequence and also
    /// rejects zero/regressive `pub_global_seq` values.
    #[test]
    fn strict_monotonicity_under_active_slot_before_global_seq_interleaving() {
        let (m_name, e_name) = unique_names("p1_08_interleave");
        let slot_bytes = 16 * 16 * 4;
        let mut writer = AetherShmWriter::create(&m_name, &e_name, slot_bytes).unwrap();
        let my_pid = std::process::id();
        let mut reader = AetherShmReader::open_for_pid(&m_name, &e_name, Some(my_pid)).unwrap();

        // Publish frame 1 normally (`active_slot = 0`, `global_seq = 1`), leaving reader unpolled.
        let f1 = [0x11, 0x11, 0x11, 0xFF].repeat(4);
        assert!(writer.publish_frame(2, 2, AETHER_SHM_FORMAT_RGBA8888, &f1, 10));

        // Simulate producer publishing frame 2 into slot 1, storing `active_slot = 1`,
        // and PAUSING BEFORE updating `hdr.global_seq` (which stays 1!).
        let f2 = [0x22, 0x22, 0x22, 0xFF].repeat(4);
        unsafe {
            let hdr = &*(writer.ptr as *const ShmGlobalHeader);
            let slot_idx = 1usize;
            let sh_off = AETHER_SHM_GLOBAL_HEADER_SIZE + slot_idx * AETHER_SHM_SLOT_HEADER_SIZE;
            let slot = &*(writer.ptr.add(sh_off) as *const ShmSlotHeader);
            let data_off = AETHER_SHM_HEADER_TOTAL_SIZE + slot_idx * writer.slot_size;
            std::ptr::copy_nonoverlapping(f2.as_ptr(), writer.ptr.add(data_off), f2.len());
            slot.width.store(2, Ordering::Relaxed);
            slot.height.store(2, Ordering::Relaxed);
            slot.stride.store(8, Ordering::Relaxed);
            slot.format
                .store(AETHER_SHM_FORMAT_RGBA8888, Ordering::Relaxed);
            slot.timestamp_us.store(20, Ordering::Relaxed);
            slot.generation.store(writer.generation, Ordering::Relaxed);
            slot.pub_global_seq.store(2, Ordering::Relaxed);
            slot.slot_seq.store(2, Ordering::Release);
            hdr.active_slot.store(slot_idx as u32, Ordering::Release);
            // Intentionally NOT storing hdr.global_seq = 2 yet!
        }

        let mut buf = Vec::new();
        // Call 1 sees gseq=1 > last=0, pins active_slot=1, reads pub_global_seq=2.
        match reader.wait_and_read_outcome(&mut buf, Duration::from_millis(20)) {
            ShmReadOutcome::Frame(m) => {
                assert_eq!(m.seq, 2);
                assert_eq!(buf, f2);
            }
            other => panic!("expected Frame(seq=2), got {other:?}"),
        }

        // Call 2 while hdr.global_seq is STILL 1 (lagging behind last_global_seq=2):
        // MUST return NoNewFrame, NEVER duplicate Frame(seq=2)!
        assert_eq!(
            reader.wait_and_read_outcome(&mut buf, Duration::from_millis(5)),
            ShmReadOutcome::NoNewFrame
        );

        // Producer resumes and stores hdr.global_seq = 2 + signals event:
        // STILL must return NoNewFrame because seq=2 was already acknowledged!
        unsafe {
            let hdr = &*(writer.ptr as *const ShmGlobalHeader);
            hdr.global_seq.store(2, Ordering::Release);
            win32::SetEvent(writer.event);
        }
        assert_eq!(
            reader.wait_and_read_outcome(&mut buf, Duration::from_millis(5)),
            ShmReadOutcome::NoNewFrame
        );

        // Simulate a regressive slot (pub_global_seq = 1 < last_global_seq = 2) with bumped global_seq=3:
        unsafe {
            let hdr = &*(writer.ptr as *const ShmGlobalHeader);
            let sh_off = AETHER_SHM_GLOBAL_HEADER_SIZE + AETHER_SHM_SLOT_HEADER_SIZE;
            let slot = &*(writer.ptr.add(sh_off) as *const ShmSlotHeader);
            slot.pub_global_seq.store(1, Ordering::Release);
            hdr.global_seq.store(3, Ordering::Release);
            win32::SetEvent(writer.event);
        }
        assert_eq!(
            reader.wait_and_read_outcome(&mut buf, Duration::from_millis(5)),
            ShmReadOutcome::NoNewFrame
        );

        // Normal next publish (`seq = 4`) advances cleanly and strictly monotonically.
        let f4 = [0x44, 0x44, 0x44, 0xFF].repeat(4);
        assert!(writer.publish_frame(2, 2, AETHER_SHM_FORMAT_RGBA8888, &f4, 40));
        match reader.wait_and_read_outcome(&mut buf, Duration::from_millis(50)) {
            ShmReadOutcome::Frame(m) => {
                assert_eq!(m.seq, 4);
                assert_eq!(buf, f4);
            }
            other => panic!("expected Frame(seq=4), got {other:?}"),
        }
    }

    /// Targeted regression test for parallel-workstream advisory P1-14 (synchronized via Barrier &
    /// deterministic final-frame acknowledgement rather than scheduler-dependent sleeps, P2-01):
    /// Verifies that under high-contention rapid resolution/format flips with 3 concurrent readers
    /// (exceeding a naive 3-slot ring), per-slot `ShmSlotHeader` metadata + odd/even `slot_seq`
    /// seqlock + `ReaderPin` + per-slot `pub_global_seq` guarantee:
    ///   1. Zero torn pixels and zero metadata/pixel dimension mismatch,
    ///   2. Strictly monotonic observed `pub_global_seq`,
    ///   3. Final published frame (#400) is never permanently skipped by a concurrent copy race.
    #[test]
    fn p1_14_high_contention_resolution_flip_and_final_frame_consistency() {
        use std::sync::{atomic::AtomicUsize, Barrier, Condvar, Mutex};
        use std::time::Instant;

        let (m_name, e_name) = unique_names("p1_14");
        let slot_bytes = 64 * 64 * 4;
        let mut writer = AetherShmWriter::create(&m_name, &e_name, slot_bytes).unwrap();
        let my_pid = std::process::id();
        let total_frames: u32 = 400;
        let start_barrier = Arc::new(Barrier::new(4));
        let ack_state = Arc::new((Mutex::new(0usize), Condvar::new()));
        let ack_count = Arc::new(AtomicUsize::new(0));

        let spawn_reader = |delay_us: u64| {
            let m = m_name.clone();
            let e = e_name.clone();
            let barrier = start_barrier.clone();
            let acks = ack_state.clone();
            let ack_n = ack_count.clone();
            std::thread::spawn(move || {
                let mut reader = AetherShmReader::open_for_pid(&m, &e, Some(my_pid)).unwrap();
                barrier.wait();
                let mut buf = Vec::new();
                let mut last_seq = 0u64;
                let mut last_tag = 0u32;
                let mut frames_seen = 0u32;

                loop {
                    match reader.wait_and_read_outcome(&mut buf, Duration::from_millis(15)) {
                        ShmReadOutcome::Frame(meta) => {
                            assert!(
                                meta.seq > last_seq,
                                "pub_global_seq must be strictly monotonic ({} <= {})",
                                meta.seq,
                                last_seq
                            );
                            let expected_len = (meta.width as usize) * (meta.height as usize) * 4;
                            assert_eq!(
                                buf.len(),
                                expected_len,
                                "metadata/buffer length mismatch on seq={}",
                                meta.seq
                            );
                            let n = meta.timestamp_us as u32;
                            let (ew, eh) = match n % 4 {
                                0 => (32u32, 16u32),
                                1 => (16u32, 32u32),
                                2 => (48u32, 24u32),
                                _ => (24u32, 48u32),
                            };
                            assert_eq!(
                                (meta.width, meta.height),
                                (ew, eh),
                                "dimension/timestamp metadata tear on frame n={n}"
                            );
                            let r = (n & 0xFF) as u8;
                            let g = ((n >> 1) & 0xFF) as u8;
                            let b = ((n.wrapping_mul(3)) & 0xFF) as u8;
                            assert!(
                                buf.chunks_exact(4).all(|px| px == [r, g, b, 0xFF]),
                                "pixel tear detected on frame n={n} seq={}",
                                meta.seq
                            );
                            last_seq = meta.seq;
                            last_tag = n;
                            frames_seen += 1;
                            if last_tag == total_frames {
                                let (lock, cvar) = &*acks;
                                let mut guard = lock.lock().unwrap();
                                *guard += 1;
                                ack_n.fetch_add(1, AO::Release);
                                cvar.notify_all();
                                break;
                            }
                            if delay_us > 0 {
                                std::thread::sleep(Duration::from_micros(delay_us));
                            }
                        }
                        ShmReadOutcome::Closed => break,
                        ShmReadOutcome::NoNewFrame => {}
                    }
                }
                (frames_seen, last_tag, last_seq)
            })
        };

        let r1 = spawn_reader(0);
        let r2 = spawn_reader(100);
        let r3 = spawn_reader(250);

        // Synchronize until all 3 readers have opened SHM before publishing frame 1.
        start_barrier.wait();

        let mut published = 0u32;
        for n in 1..=total_frames {
            let (w, h) = match n % 4 {
                0 => (32u32, 16u32),
                1 => (16u32, 32u32),
                2 => (48u32, 24u32),
                _ => (24u32, 48u32),
            };
            let r = (n & 0xFF) as u8;
            let g = ((n >> 1) & 0xFF) as u8;
            let b = ((n.wrapping_mul(3)) & 0xFF) as u8;
            let is_bgra = n % 2 == 1;
            let px = if is_bgra {
                [b, g, r, 0xFF].repeat((w * h) as usize)
            } else {
                [r, g, b, 0xFF].repeat((w * h) as usize)
            };
            let fmt = if is_bgra {
                AETHER_SHM_FORMAT_BGRA8888
            } else {
                AETHER_SHM_FORMAT_RGBA8888
            };
            let deadline =
                Instant::now() + Duration::from_millis(if n == total_frames { 500 } else { 5 });
            let mut ok = false;
            loop {
                if writer.publish_frame(w, h, fmt, &px, n as u64) {
                    ok = true;
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::yield_now();
            }
            if ok {
                published += 1;
            }
            if n == total_frames {
                assert!(
                    ok,
                    "final frame #{total_frames} must publish cleanly within 500ms"
                );
            }
        }
        assert!(published >= 150, "published={published} too low");

        // Deterministically wait for all 3 readers to acknowledge the final frame (bounded 2s timeout).
        {
            let (lock, cvar) = &*ack_state;
            let mut guard = lock.lock().unwrap();
            let wait_deadline = Instant::now() + Duration::from_secs(2);
            while *guard < 3 {
                let rem = wait_deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                let (g, _) = cvar.wait_timeout(guard, rem).unwrap();
                guard = g;
            }
        }
        writer.signal_shutdown();

        for (idx, h) in [r1, r2, r3].into_iter().enumerate() {
            let (seen, last_tag, last_seq) = h.join().unwrap();
            assert!(
                seen >= 1 && last_tag == total_frames && last_seq == published as u64,
                "reader {idx} missed final frame (seen={seen}, last_tag={last_tag}, last_seq={last_seq}, published={published}, acked={})",
                ack_count.load(AO::Acquire)
            );
        }
    }

    #[test]
    fn rejects_invalid_slot_sizes_and_nul_names() {
        let (m_name, e_name) = unique_names("bad");
        assert!(AetherShmWriter::create(&m_name, &e_name, 0).is_err());
        assert!(AetherShmWriter::create(&m_name, &e_name, AETHER_SHM_MAX_SLOT_SIZE + 4).is_err());
        assert!(AetherShmWriter::create("Local\\bad\0name", &e_name, 4096).is_err());
        assert_eq!(required_shm_slot_size(3840, 2160), AETHER_SHM_MAX_SLOT_SIZE);
        assert_eq!(
            required_shm_slot_size(1280, 720),
            AETHER_SHM_DEFAULT_SLOT_SIZE
        );
    }

    #[test]
    fn dirty_rect_partial_copy_rotation_skip_and_bounds_fallback() {
        assert_eq!(
            unpack_dirty_rect(pack_dirty_rect(12, 34, 560, 780)),
            (12, 34, 560, 780)
        );
        let (m_name, e_name) = unique_names("dirty_rect");
        let mut writer = AetherShmWriter::create(&m_name, &e_name, 32 * 32 * 4).unwrap();
        let mut reader = AetherShmReader::open(&m_name, &e_name).unwrap();
        let mut dst = Vec::new();

        // Frame 1 (8x4 RGBA): full frame filled with [10, 20, 30, 255]
        let frame1 = [10u8, 20, 30, 255].repeat(8 * 4);
        assert!(writer.publish_frame_dirty(
            8,
            4,
            AETHER_SHM_FORMAT_RGBA8888,
            &frame1,
            100,
            Some((0, 1, 8, 1)),
        ));
        let meta1 = reader
            .wait_and_read_rgba(&mut dst, Duration::from_millis(200))
            .expect("frame 1");
        assert_eq!(meta1.seq, 1);
        assert_eq!(dst, frame1); // First frame always copies full frame.

        // Frame 2 (8x4 BGRA): row 1 changed to red in BGRA ([0, 0, 250, 255]), other rows differ in source
        // to prove ONLY dirty row 1 is copied & swapped while rows 0, 2, 3 stay preserved in dst.
        let mut frame2 = [99u8, 88, 77, 255].repeat(8 * 4);
        for x in 0..8 {
            let off = (8 + x) * 4;
            frame2[off..off + 4].copy_from_slice(&[0, 0, 250, 255]); // BGRA -> RGBA [250, 0, 0, 255]
        }
        assert!(writer.publish_frame_dirty(
            8,
            4,
            AETHER_SHM_FORMAT_BGRA8888,
            &frame2,
            200,
            Some((0, 1, 8, 1)),
        ));
        let meta2 = reader
            .wait_and_read_rgba(&mut dst, Duration::from_millis(200))
            .expect("frame 2");
        assert_eq!(meta2.seq, 2);
        assert_eq!(meta2.dirty_rect, Some((0, 1, 8, 1)));
        assert_eq!(&dst[0..4], &[10, 20, 30, 255]); // Row 0 untouched!
        assert_eq!(&dst[8 * 4..8 * 4 + 4], &[250, 0, 0, 255]); // Row 1 copied & BGRA->RGBA swapped!
        assert_eq!(&dst[16 * 4..16 * 4 + 4], &[10, 20, 30, 255]); // Row 2 untouched!

        // Frame 3 + Frame 4: reader skips Frame 3 -> Frame 4 MUST fall back to full copy even with dirty_rect!
        let frame3 = [50u8, 60, 70, 255].repeat(8 * 4);
        assert!(writer.publish_frame_dirty(
            8,
            4,
            AETHER_SHM_FORMAT_RGBA8888,
            &frame3,
            300,
            Some((0, 0, 8, 1)),
        ));
        let frame4 = [77u8, 88, 99, 255].repeat(8 * 4);
        assert!(writer.publish_frame_dirty(
            8,
            4,
            AETHER_SHM_FORMAT_RGBA8888,
            &frame4,
            400,
            Some((0, 3, 8, 1)),
        ));
        let meta4 = reader
            .wait_and_read_rgba(&mut dst, Duration::from_millis(200))
            .expect("frame 4");
        assert_eq!(meta4.seq, 4);
        assert_eq!(dst, frame4); // Skipped frame -> full frame copied cleanly!

        // Frame 5 (4x8 rotated — SAME byte count as 8x4!): MUST fall back to full copy!
        let frame5 = [11u8, 22, 33, 255].repeat(4 * 8);
        assert!(writer.publish_frame_dirty(
            4,
            8,
            AETHER_SHM_FORMAT_RGBA8888,
            &frame5,
            500,
            Some((0, 0, 4, 2)),
        ));
        let meta5 = reader
            .wait_and_read_rgba(&mut dst, Duration::from_millis(200))
            .expect("frame 5");
        assert_eq!(meta5.width, 4);
        assert_eq!(meta5.height, 8);
        assert_eq!(dst, frame5);

        // Frame 6: out-of-bounds dirty rect MUST fail closed to flags=0 (`dirty_rect == None`).
        let frame6 = [44u8, 55, 66, 255].repeat(4 * 8);
        assert!(writer.publish_frame_dirty(
            4,
            8,
            AETHER_SHM_FORMAT_RGBA8888,
            &frame6,
            600,
            Some((2, 0, 4, 8)), // 2 + 4 > 4 out of bounds!
        ));
        let meta6 = reader
            .wait_and_read_rgba(&mut dst, Duration::from_millis(200))
            .expect("frame 6");
        assert_eq!(meta6.dirty_rect, None);
        assert_eq!(dst, frame6);
    }

    #[cfg(windows)]
    #[test]
    fn stale_pin_reclamation_and_dropped_frame_force_full() {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let map = shm_mapping_name(5599, &nonce);
        let evt = shm_event_name(5599, &nonce);
        let mut writer = AetherShmWriter::create(&map, &evt, 8 * 4 * 4).unwrap();
        let mut reader = AetherShmReader::open(&map, &evt).unwrap();
        assert!(!win32::is_pid_alive(0), "PID 0 must never count as alive");

        let frame1 = [1u8, 2, 3, 255].repeat(8 * 4);
        assert!(writer.publish_frame(8, 4, AETHER_SHM_FORMAT_RGBA8888, &frame1, 100));
        let mut dst = Vec::new();
        assert!(reader
            .wait_and_read_rgba(&mut dst, Duration::from_millis(100))
            .is_some());

        // Simulate 3 crashed readers pinning all non-active slots permanently.
        let hdr = unsafe { &*(writer.ptr as *const ShmGlobalHeader) };
        let active = hdr.active_slot.load(Ordering::Acquire) as usize;
        for idx in 0..(AETHER_SHM_NUM_SLOTS as usize) {
            if idx != active {
                let sh_off = AETHER_SHM_GLOBAL_HEADER_SIZE + idx * AETHER_SHM_SLOT_HEADER_SIZE;
                let slot = unsafe { &*(writer.ptr.add(sh_off) as *const ShmSlotHeader) };
                slot.readers.store(1, Ordering::Release);
            }
        }
        // Immediate publish drops and forces the next publish to emit a full frame.
        let frame2 = [9u8, 8, 7, 255].repeat(8 * 4);
        assert!(!writer.publish_frame_dirty(
            8,
            4,
            AETHER_SHM_FORMAT_RGBA8888,
            &frame2,
            200,
            Some((0, 0, 8, 1)),
        ));
        assert!(writer.force_full);

        std::thread::sleep(Duration::from_millis(280));
        let frame3 = [42u8, 43, 44, 255].repeat(8 * 4);
        assert!(writer.publish_frame_dirty(
            8,
            4,
            AETHER_SHM_FORMAT_RGBA8888,
            &frame3,
            300,
            Some((0, 0, 8, 1)),
        ));
        let meta3 = reader
            .wait_and_read_rgba(&mut dst, Duration::from_millis(200))
            .expect("frame 3 after stale-pin reclaim");
        assert_eq!(
            meta3.dirty_rect, None,
            "dropped frame must force full frame"
        );
        assert_eq!(dst, frame3);
    }
}
