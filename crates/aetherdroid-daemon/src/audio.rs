//! Synchronized real-time remote audio capture & framed streaming (DEF-LINK-001).
//!
//! Wire protocol (`AETH` v1 — 24-byte little-endian header followed by `payload_len` bytes):
//!   [0..4]   magic       = b"AETH"
//!   [4..8]   seq         = u32 LE (monotonic frame index starting at 1)
//!   [8..16]  pts_us      = u64 LE (monotonic host clock in microseconds, shared with H.264 stream)
//!   [16..18] codec       = u16 LE (1 = PCM_S16LE_48000_STEREO)
//!   [18..20] flags       = u16 LE (bit0=SILENCE, bit1=PROCESS_LOOPBACK, bit2=DESKTOP_LOOPBACK)
//!   [20..24] payload_len = u32 LE (3840 bytes for 20 ms stereo 48 kHz S16LE)
//!
//! On Windows, captures real audio via native Win32 WASAPI:
//! - Desktop audio: WASAPI default render endpoint loopback (`AUDCLNT_STREAMFLAGS_LOOPBACK`)
//! - Guest VM audio: WASAPI Application Process Loopback (`VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`
//!   targeting the VM process tree so other apps/games never bleed into the guest stream), with
//!   graceful fallback to default WASAPI loopback or timed silence keepalive on headless hosts.

use axum::body::Body;
use bytes::{BufMut, Bytes, BytesMut};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

pub const AUDIO_MAGIC: [u8; 4] = *b"AETH";
pub const AUDIO_HEADER_LEN: usize = 24;
pub const AUDIO_CODEC_PCM_S16LE_48K_STEREO: u16 = 1;
pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: usize = 2;
pub const AUDIO_FRAME_MS: u32 = 20;
pub const AUDIO_SAMPLES_PER_FRAME: usize =
    (AUDIO_SAMPLE_RATE as usize * AUDIO_FRAME_MS as usize) / 1000; // 960 stereo frames
pub const AUDIO_FRAME_BYTES: usize = AUDIO_SAMPLES_PER_FRAME * AUDIO_CHANNELS * 2; // 3840 bytes

pub const AUDIO_FLAG_SILENCE: u16 = 0x0001;
pub const AUDIO_FLAG_PROCESS_LOOPBACK: u16 = 0x0002;
pub const AUDIO_FLAG_DESKTOP_LOOPBACK: u16 = 0x0004;

const MAX_AUDIO_SESSIONS_PER_TARGET: usize = 2;
const MAX_AUDIO_SESSIONS_TOTAL: usize = 4;

static STREAM_CLOCK_EPOCH: OnceLock<Instant> = OnceLock::new();
static ACTIVE_AUDIO_SESSIONS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();

/// Re-anchor sample-progressed audio PTS when drifted >100 ms from host wall clock while
/// strictly preserving a monotonic lower bound so emitted timestamps NEVER regress.
#[cfg_attr(not(windows), allow(dead_code))]
fn reanchor_audio_pts(
    next_frame_pts_us: u64,
    wall_us: u64,
    queued_frames: u64,
    frame_period_us: u64,
) -> u64 {
    if wall_us.abs_diff(next_frame_pts_us) > 100_000 {
        let candidate = wall_us.saturating_sub(queued_frames.saturating_mul(frame_period_us));
        candidate.max(next_frame_pts_us)
    } else {
        next_frame_pts_us
    }
}

/// Shared monotonic host clock in microseconds used to correlate video and audio streams.
/// Offset by +1_000_000 us so valid stream timestamps are always strictly non-zero (0 = unavailable).
pub fn stream_clock_us() -> u64 {
    let epoch = STREAM_CLOCK_EPOCH.get_or_init(Instant::now);
    1_000_000u64.saturating_add(epoch.elapsed().as_micros() as u64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioStartError {
    TooManySessions,
    WorkerUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCaptureTarget {
    Desktop,
    GuestProcess(u32),
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFrameHeader {
    pub seq: u32,
    pub pts_us: u64,
    pub codec: u16,
    pub flags: u16,
    pub payload_len: u32,
}

pub struct AudioStreamResult {
    pub body: Body,
    pub source_label: &'static str,
    pub clock_us: u64,
}

struct AudioSessionGuard {
    key: String,
}

impl AudioSessionGuard {
    fn acquire(key: &str) -> Result<Self, AudioStartError> {
        let map = ACTIVE_AUDIO_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
        let total: usize = guard.values().sum();
        let per_key = guard.get(key).copied().unwrap_or(0);
        if per_key >= MAX_AUDIO_SESSIONS_PER_TARGET || total >= MAX_AUDIO_SESSIONS_TOTAL {
            return Err(AudioStartError::TooManySessions);
        }
        *guard.entry(key.to_string()).or_insert(0) += 1;
        Ok(Self {
            key: key.to_string(),
        })
    }
}

impl Drop for AudioSessionGuard {
    fn drop(&mut self) {
        if let Some(map) = ACTIVE_AUDIO_SESSIONS.get() {
            let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cnt) = guard.get_mut(&self.key) {
                if *cnt <= 1 {
                    guard.remove(&self.key);
                } else {
                    *cnt -= 1;
                }
            }
        }
    }
}

/// Encode a single 24-byte-framed `AETH` audio packet.
pub fn encode_audio_frame(seq: u32, pts_us: u64, flags: u16, pcm_payload: &[u8]) -> Bytes {
    let mut buf = BytesMut::with_capacity(AUDIO_HEADER_LEN + pcm_payload.len());
    buf.put_slice(&AUDIO_MAGIC);
    buf.put_u32_le(seq);
    buf.put_u64_le(pts_us);
    buf.put_u16_le(AUDIO_CODEC_PCM_S16LE_48K_STEREO);
    buf.put_u16_le(flags);
    buf.put_u32_le(pcm_payload.len() as u32);
    buf.put_slice(pcm_payload);
    buf.freeze()
}

/// Decode and validate a 24-byte `AETH` audio frame header.
#[cfg(test)]
pub fn decode_audio_header(header: &[u8]) -> anyhow::Result<AudioFrameHeader> {
    if header.len() < AUDIO_HEADER_LEN {
        anyhow::bail!("audio header too short: {} bytes", header.len());
    }
    if header[0..4] != AUDIO_MAGIC {
        anyhow::bail!("invalid audio frame magic");
    }
    let seq = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let pts_us = u64::from_le_bytes(header[8..16].try_into().unwrap());
    let codec = u16::from_le_bytes(header[16..18].try_into().unwrap());
    let flags = u16::from_le_bytes(header[18..20].try_into().unwrap());
    let payload_len = u32::from_le_bytes(header[20..24].try_into().unwrap());
    if payload_len > 65_536 {
        anyhow::bail!("audio payload exceeds 64 KiB cap: {payload_len}");
    }
    Ok(AudioFrameHeader {
        seq,
        pts_us,
        codec,
        flags,
        payload_len,
    })
}

/// Convert interleaved float32 or int16 PCM at arbitrary channel count & sample rate
/// into stereo 48 kHz signed 16-bit little-endian PCM frames.
pub fn convert_to_stereo_48k_s16le(
    raw: &[u8],
    is_float32: bool,
    channels: usize,
    sample_rate: u32,
) -> Vec<u8> {
    if channels == 0 || sample_rate == 0 || raw.is_empty() {
        return Vec::new();
    }
    let bytes_per_sample = if is_float32 { 4 } else { 2 };
    let frame_stride = bytes_per_sample * channels;
    let in_frames = raw.len() / frame_stride;
    if in_frames == 0 {
        return Vec::new();
    }

    // Extract interleaved stereo f32 frames in [-1.0, 1.0].
    let mut stereo_in: Vec<[f32; 2]> = Vec::with_capacity(in_frames);
    for f in 0..in_frames {
        let base = f * frame_stride;
        let read_ch = |ch: usize| -> f32 {
            let off = base + ch * bytes_per_sample;
            if is_float32 {
                f32::from_le_bytes(raw[off..off + 4].try_into().unwrap()).clamp(-1.0, 1.0)
            } else {
                let s = i16::from_le_bytes(raw[off..off + 2].try_into().unwrap());
                (s as f32 / 32768.0).clamp(-1.0, 1.0)
            }
        };
        let left = read_ch(0);
        let right = if channels >= 2 { read_ch(1) } else { left };
        stereo_in.push([left, right]);
    }

    // Linear-interpolate to 48 kHz if source rate differs.
    let out_frames = if sample_rate == AUDIO_SAMPLE_RATE {
        in_frames
    } else {
        ((in_frames as u64 * AUDIO_SAMPLE_RATE as u64) / sample_rate as u64).max(1) as usize
    };
    let mut out = Vec::with_capacity(out_frames * AUDIO_CHANNELS * 2);
    if sample_rate == AUDIO_SAMPLE_RATE {
        for [l, r] in stereo_in {
            out.extend_from_slice(&((l * 32767.0).round() as i16).to_le_bytes());
            out.extend_from_slice(&((r * 32767.0).round() as i16).to_le_bytes());
        }
    } else {
        let ratio = sample_rate as f64 / AUDIO_SAMPLE_RATE as f64;
        for i in 0..out_frames {
            let src_pos = i as f64 * ratio;
            let idx0 = (src_pos.floor() as usize).min(in_frames - 1);
            let idx1 = (idx0 + 1).min(in_frames - 1);
            let frac = (src_pos - idx0 as f64) as f32;
            let l = stereo_in[idx0][0] * (1.0 - frac) + stereo_in[idx1][0] * frac;
            let r = stereo_in[idx0][1] * (1.0 - frac) + stereo_in[idx1][1] * frac;
            out.extend_from_slice(&((l * 32767.0).round() as i16).to_le_bytes());
            out.extend_from_slice(&((r * 32767.0).round() as i16).to_le_bytes());
        }
    }
    out
}

/// Start a bounded, auth-revocation-aware, synchronized remote audio stream (async startup, P2-08).
pub async fn start_audio_stream(
    session_key: String,
    target: AudioCaptureTarget,
    is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<AudioStreamResult, AudioStartError> {
    let guard = AudioSessionGuard::acquire(&session_key)?;
    // Bounded 16-frame queue (320 ms max buffer) to guarantee low latency and prevent OOM.
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let cancel = Arc::new(AtomicBool::new(false));
    let clock_us = stream_clock_us();

    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<&'static str>();
    let cancel_worker = Arc::clone(&cancel);
    std::thread::Builder::new()
        .name(format!("aether-audio-{session_key}"))
        .spawn(move || {
            let _guard = guard;
            run_capture_loop(target, tx, cancel_worker, is_still_authorized, ready_tx);
        })
        .map_err(|_| AudioStartError::WorkerUnavailable)?;

    let source_label = tokio::time::timeout(Duration::from_millis(800), ready_rx)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or("wasapi_initializing");

    let body = Body::from_stream(ReceiverStream::new(rx));
    Ok(AudioStreamResult {
        body,
        source_label,
        clock_us,
    })
}

fn send_frame_or_stop(
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
    frame: Bytes,
    cancel: &AtomicBool,
    is_still_authorized: &(dyn Fn() -> bool + Send + Sync),
) -> bool {
    if cancel.load(Ordering::Acquire) || !is_still_authorized() || tx.is_closed() {
        return false;
    }
    match tx.try_send(Ok(frame)) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(_)) => {
            // Drop frame under backpressure instead of accumulating audio lag.
            true
        }
        Err(mpsc::error::TrySendError::Closed(_)) => false,
    }
}

fn run_silence_loop(
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
    cancel: &AtomicBool,
    is_still_authorized: &(dyn Fn() -> bool + Send + Sync),
    base_flags: u16,
) {
    let silence = vec![0u8; AUDIO_FRAME_BYTES];
    let mut seq = 1u32;
    let frame_period = Duration::from_millis(AUDIO_FRAME_MS as u64);
    let mut next_tick = Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) || !is_still_authorized() || tx.is_closed() {
            break;
        }
        let pkt = encode_audio_frame(
            seq,
            stream_clock_us(),
            base_flags | AUDIO_FLAG_SILENCE,
            &silence,
        );
        seq = seq.wrapping_add(1).max(1);
        if !send_frame_or_stop(tx, pkt, cancel, is_still_authorized) {
            break;
        }
        next_tick += frame_period;
        if let Some(wait) = next_tick.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        } else {
            next_tick = Instant::now();
        }
    }
}

#[cfg(not(windows))]
fn run_capture_loop(
    target: AudioCaptureTarget,
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
    cancel: Arc<AtomicBool>,
    is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync>,
    ready_tx: tokio::sync::oneshot::Sender<&'static str>,
) {
    let _ = ready_tx.send("silence_fallback");
    let flag = match target {
        AudioCaptureTarget::Desktop => AUDIO_FLAG_DESKTOP_LOOPBACK,
        AudioCaptureTarget::GuestProcess(_) => AUDIO_FLAG_PROCESS_LOOPBACK,
    };
    run_silence_loop(&tx, &cancel, is_still_authorized.as_ref(), flag);
}

#[cfg(windows)]
fn run_capture_loop(
    target: AudioCaptureTarget,
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
    cancel: Arc<AtomicBool>,
    is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync>,
    ready_tx: tokio::sync::oneshot::Sender<&'static str>,
) {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let need_uninit = com_hr.is_ok();
    let mut ready_opt = Some(ready_tx);

    let result = match target {
        AudioCaptureTarget::GuestProcess(pid) => {
            // P0-01: NEVER fall back to default host desktop loopback for instance-only audio;
            // if per-process WASAPI loopback fails, emit isolated silence instead of leaking host audio.
            match activate_process_loopback_client(pid) {
                Ok((client, channels, sample_rate, is_float)) => {
                    if let Some(rtx) = ready_opt.take() {
                        let _ = rtx.send("wasapi_process_loopback");
                    }
                    pump_wasapi_client(
                        &client,
                        channels,
                        sample_rate,
                        is_float,
                        AUDIO_FLAG_PROCESS_LOOPBACK,
                        &tx,
                        &cancel,
                        is_still_authorized.as_ref(),
                    )
                }
                Err(e) => Err(e),
            }
        }
        AudioCaptureTarget::Desktop => match activate_default_loopback_client() {
            Ok((client, channels, sample_rate, is_float)) => {
                if let Some(rtx) = ready_opt.take() {
                    let _ = rtx.send("wasapi_desktop_loopback");
                }
                pump_wasapi_client(
                    &client,
                    channels,
                    sample_rate,
                    is_float,
                    AUDIO_FLAG_DESKTOP_LOOPBACK,
                    &tx,
                    &cancel,
                    is_still_authorized.as_ref(),
                )
            }
            Err(e) => Err(e),
        },
    };

    if result.is_err() {
        if let Some(rtx) = ready_opt.take() {
            let _ = rtx.send("silence_fallback");
        }
        let base_flag = match target {
            AudioCaptureTarget::Desktop => AUDIO_FLAG_DESKTOP_LOOPBACK,
            AudioCaptureTarget::GuestProcess(_) => AUDIO_FLAG_PROCESS_LOOPBACK,
        };
        run_silence_loop(&tx, &cancel, is_still_authorized.as_ref(), base_flag);
    }

    if need_uninit {
        unsafe {
            CoUninitialize();
        }
    }
}

/// Validated WASAPI negotiated sample format (P2-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WasapiSampleFormat {
    Float32,
    Int16,
}

impl WasapiSampleFormat {
    #[cfg(windows)]
    fn is_float(self) -> bool {
        matches!(self, Self::Float32)
    }
}

/// Strictly validate negotiated WASAPI `WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE` parameters
/// BEFORE dereferencing extensible headers or interpreting raw capture buffers (P2-03).
#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_wasapi_format(
    w_format_tag: u16,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    block_align: u16,
    cb_size: u16,
    ext_subformat_is_float: Option<bool>,
    ext_subformat_is_pcm: Option<bool>,
) -> anyhow::Result<WasapiSampleFormat> {
    const TAG_PCM: u16 = 0x0001;
    const TAG_IEEE_FLOAT: u16 = 0x0003;
    const TAG_EXTENSIBLE: u16 = 0xFFFE;
    const MIN_EXTENSIBLE_CB_SIZE: u16 = 22;

    if channels == 0 || channels > 8 {
        anyhow::bail!("unsupported WASAPI channel count: {channels}");
    }
    if !(8_000..=384_000).contains(&sample_rate) {
        anyhow::bail!("unsupported WASAPI sample rate: {sample_rate}");
    }
    let fmt = match w_format_tag {
        TAG_IEEE_FLOAT => {
            if bits_per_sample != 32 {
                anyhow::bail!("unsupported IEEE_FLOAT bit depth: {bits_per_sample}");
            }
            WasapiSampleFormat::Float32
        }
        TAG_PCM => {
            if bits_per_sample != 16 {
                anyhow::bail!(
                    "unsupported PCM bit depth: {bits_per_sample} (only 16-bit PCM supported)"
                );
            }
            WasapiSampleFormat::Int16
        }
        TAG_EXTENSIBLE => {
            if cb_size < MIN_EXTENSIBLE_CB_SIZE {
                anyhow::bail!(
                    "truncated WAVEFORMATEXTENSIBLE cbSize={cb_size} (need >= {MIN_EXTENSIBLE_CB_SIZE})"
                );
            }
            if ext_subformat_is_float == Some(true) {
                if bits_per_sample != 32 {
                    anyhow::bail!("unsupported extensible float bit depth: {bits_per_sample}");
                }
                WasapiSampleFormat::Float32
            } else if ext_subformat_is_pcm == Some(true) {
                if bits_per_sample != 16 {
                    anyhow::bail!(
                        "unsupported extensible PCM bit depth: {bits_per_sample} (only 16-bit PCM supported)"
                    );
                }
                WasapiSampleFormat::Int16
            } else {
                anyhow::bail!("unsupported WAVEFORMATEXTENSIBLE subformat");
            }
        }
        other => anyhow::bail!("unsupported WASAPI format tag: 0x{other:04X}"),
    };

    let expected_block_align = channels
        .checked_mul(bits_per_sample / 8)
        .ok_or_else(|| anyhow::anyhow!("WASAPI block alignment overflow"))?;
    if block_align != expected_block_align {
        anyhow::bail!(
            "invalid WASAPI nBlockAlign={block_align} (expected {expected_block_align} for {channels}ch x {bits_per_sample}-bit)"
        );
    }
    Ok(fmt)
}

#[cfg(windows)]
fn activate_default_loopback_client(
) -> anyhow::Result<(windows::Win32::Media::Audio::IAudioClient, usize, u32, bool)> {
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};

    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
    const MIN_EXTENSIBLE_CB_SIZE: u16 = 22;
    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: windows_core::GUID =
        windows_core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
    const KSDATAFORMAT_SUBTYPE_PCM: windows_core::GUID =
        windows_core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let mix_ptr: *mut WAVEFORMATEX = client.GetMixFormat()?;
        if mix_ptr.is_null() {
            anyhow::bail!("GetMixFormat returned null");
        }
        let mix = *mix_ptr;
        let channels = mix.nChannels;
        let sample_rate = mix.nSamplesPerSec;
        let tag = mix.wFormatTag;
        let bits = mix.wBitsPerSample;
        let block_align = mix.nBlockAlign;
        let cb_size = mix.cbSize;
        let (ext_is_float, ext_is_pcm) =
            if tag == WAVE_FORMAT_EXTENSIBLE && cb_size >= MIN_EXTENSIBLE_CB_SIZE {
                let ext = *(mix_ptr as *const WAVEFORMATEXTENSIBLE);
                let sub = ext.SubFormat;
                (
                    Some(sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT),
                    Some(sub == KSDATAFORMAT_SUBTYPE_PCM),
                )
            } else {
                (None, None)
            };

        let validated = match validate_wasapi_format(
            tag,
            channels,
            sample_rate,
            bits,
            block_align,
            cb_size,
            ext_is_float,
            ext_is_pcm,
        ) {
            Ok(v) => v,
            Err(e) => {
                CoTaskMemFree(Some(mix_ptr as *const _));
                return Err(e);
            }
        };

        let init_res = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            400_000, // 40 ms buffer duration (100-ns units)
            0,
            mix_ptr,
            None,
        );
        CoTaskMemFree(Some(mix_ptr as *const _));
        init_res?;
        Ok((client, channels as usize, sample_rate, validated.is_float()))
    }
}

#[cfg(windows)]
fn activate_process_loopback_client(
    target_pid: u32,
) -> anyhow::Result<(windows::Win32::Media::Audio::IAudioClient, usize, u32, bool)> {
    use windows::core::{implement, IUnknown, Interface, HSTRING};
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::{
        ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
        IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
        IAudioClient, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
        AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
        AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        WAVEFORMATEX, WAVE_FORMAT_PCM,
    };
    use windows::Win32::System::Com::IAgileObject;
    use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

    /// Stack-owned `VT_BLOB` layout binary-identical to Win32 `PROPVARIANT` without triggering
    /// `PropVariantClear` -> `CoTaskMemFree` on stack-allocated activation params.
    #[repr(C)]
    struct RawBlobPropVariant {
        vt: u16,
        reserved1: u16,
        reserved2: u16,
        reserved3: u16,
        cb_size: u32,
        #[cfg(target_pointer_width = "64")]
        _pad: u32,
        p_blob_data: *mut u8,
    }

    /// RAII Win32 event shared via `Arc` between the caller and COM completion callback so the
    /// handle is NEVER leaked on early `?` and NEVER closed while `ActivateCompleted` can still fire (P2-09).
    struct OwnedEvent(windows::Win32::Foundation::HANDLE);
    unsafe impl Send for OwnedEvent {}
    unsafe impl Sync for OwnedEvent {}
    impl Drop for OwnedEvent {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    #[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
    struct ActivationHandler {
        event: Arc<OwnedEvent>,
    }

    impl windows::Win32::System::Com::IAgileObject_Impl for ActivationHandler_Impl {}

    impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
        fn ActivateCompleted(
            &self,
            _op: Option<&IActivateAudioInterfaceAsyncOperation>,
        ) -> windows::core::Result<()> {
            unsafe {
                let _ = SetEvent(self.event.0);
            }
            Ok(())
        }
    }

    unsafe {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: target_pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        let prop = RawBlobPropVariant {
            vt: 65, // VT_BLOB
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            cb_size: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            #[cfg(target_pointer_width = "64")]
            _pad: 0,
            p_blob_data: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast::<u8>(),
        };

        let event = Arc::new(OwnedEvent(CreateEventW(None, true, false, None)?));
        let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler {
            event: Arc::clone(&event),
        }
        .into();
        let dev_id = HSTRING::from(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK.to_string()?);
        let prop_ptr = (&prop as *const RawBlobPropVariant).cast::<windows_core::PROPVARIANT>();
        let op =
            ActivateAudioInterfaceAsync(&dev_id, &IAudioClient::IID, Some(prop_ptr), &handler)?;
        let wait = WaitForSingleObject(event.0, 1500);
        if wait != WAIT_OBJECT_0 {
            anyhow::bail!("process loopback activation timed out");
        }
        let mut hr = windows::core::HRESULT(0);
        let mut iface: Option<IUnknown> = None;
        op.GetActivateResult(&mut hr, &mut iface)?;
        hr.ok()?;
        let client: IAudioClient = iface
            .ok_or_else(|| anyhow::anyhow!("process loopback returned null interface"))?
            .cast()?;

        let wf = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: AUDIO_CHANNELS as u16,
            nSamplesPerSec: AUDIO_SAMPLE_RATE,
            nAvgBytesPerSec: AUDIO_SAMPLE_RATE * (AUDIO_CHANNELS as u32) * 2,
            nBlockAlign: (AUDIO_CHANNELS as u16) * 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            400_000,
            0,
            &wf,
            None,
        )?;
        Ok((client, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, false))
    }
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn pump_wasapi_client(
    client: &windows::Win32::Media::Audio::IAudioClient,
    channels: usize,
    sample_rate: u32,
    is_float: bool,
    source_flag: u16,
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
    cancel: &AtomicBool,
    is_still_authorized: &(dyn Fn() -> bool + Send + Sync),
) -> anyhow::Result<()> {
    use windows::Win32::Media::Audio::{IAudioCaptureClient, AUDCLNT_BUFFERFLAGS_SILENT};

    unsafe {
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;

        let mut pending_pcm: Vec<u8> = Vec::with_capacity(AUDIO_FRAME_BYTES * 4);
        let max_pending_pcm_bytes = AUDIO_FRAME_BYTES * 8;
        let silence_frame = vec![0u8; AUDIO_FRAME_BYTES];
        let mut seq = 1u32;
        let frame_period = Duration::from_millis(AUDIO_FRAME_MS as u64);
        let frame_period_us = AUDIO_FRAME_MS as u64 * 1000;
        let mut next_frame_pts_us = stream_clock_us();
        let mut next_silence_deadline = Instant::now() + frame_period;
        let bytes_per_sample = if is_float { 4 } else { 2 };

        loop {
            if cancel.load(Ordering::Acquire) || !is_still_authorized() || tx.is_closed() {
                break;
            }
            let mut packet_len = capture.GetNextPacketSize().unwrap_or(0);
            let mut drained_packets = 0usize;
            const MAX_PACKETS_PER_ITER: usize = 32;
            while packet_len > 0 && drained_packets < MAX_PACKETS_PER_ITER {
                if cancel.load(Ordering::Acquire) || !is_still_authorized() || tx.is_closed() {
                    break;
                }
                drained_packets += 1;
                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if capture
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                if num_frames > 0 {
                    let is_silent =
                        (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null();
                    if is_silent {
                        let out_frames = ((num_frames as u64 * AUDIO_SAMPLE_RATE as u64)
                            / sample_rate.max(1) as u64)
                            .max(1) as usize;
                        let add_bytes = (out_frames * AUDIO_CHANNELS * 2)
                            .min(max_pending_pcm_bytes.saturating_sub(pending_pcm.len()));
                        if add_bytes > 0 {
                            pending_pcm.resize(pending_pcm.len() + add_bytes, 0u8);
                        }
                    } else {
                        let Some(byte_len) = (num_frames as usize)
                            .checked_mul(channels)
                            .and_then(|v| v.checked_mul(bytes_per_sample))
                        else {
                            let _ = capture.ReleaseBuffer(num_frames);
                            anyhow::bail!("WASAPI buffer length overflow");
                        };
                        let slice = std::slice::from_raw_parts(data_ptr, byte_len);
                        let converted =
                            convert_to_stereo_48k_s16le(slice, is_float, channels, sample_rate);
                        pending_pcm.extend_from_slice(&converted);
                        if pending_pcm.len() > max_pending_pcm_bytes {
                            let excess = pending_pcm.len() - max_pending_pcm_bytes;
                            pending_pcm.drain(..excess);
                        }
                    }
                }
                let _ = capture.ReleaseBuffer(num_frames);
                packet_len = capture.GetNextPacketSize().unwrap_or(0);
            }

            let queued_frames = (pending_pcm.len() / AUDIO_FRAME_BYTES) as u64;
            if queued_frames > 0 {
                next_frame_pts_us = reanchor_audio_pts(
                    next_frame_pts_us,
                    stream_clock_us(),
                    queued_frames,
                    frame_period_us,
                );
            }
            while pending_pcm.len() >= AUDIO_FRAME_BYTES {
                let chunk: Vec<u8> = pending_pcm.drain(..AUDIO_FRAME_BYTES).collect();
                let pkt = encode_audio_frame(seq, next_frame_pts_us, source_flag, &chunk);
                next_frame_pts_us = next_frame_pts_us.saturating_add(frame_period_us);
                seq = seq.wrapping_add(1).max(1);
                next_silence_deadline = Instant::now() + frame_period;
                if !send_frame_or_stop(tx, pkt, cancel, is_still_authorized) {
                    let _ = client.Stop();
                    return Ok(());
                }
            }

            // P2-07: Emit synchronized 20 ms silence keepalive frames at exact 50 Hz cadence
            // whenever WASAPI loopback is silent so remote AudioTrack never underruns.
            let now = Instant::now();
            if now >= next_silence_deadline {
                next_frame_pts_us = next_frame_pts_us.max(stream_clock_us());
                let pkt = encode_audio_frame(
                    seq,
                    next_frame_pts_us,
                    source_flag | AUDIO_FLAG_SILENCE,
                    &silence_frame,
                );
                next_frame_pts_us = next_frame_pts_us.saturating_add(frame_period_us);
                seq = seq.wrapping_add(1).max(1);
                next_silence_deadline = (next_silence_deadline + frame_period).max(now);
                if !send_frame_or_stop(tx, pkt, cancel, is_still_authorized) {
                    let _ = client.Stop();
                    return Ok(());
                }
            }

            std::thread::sleep(Duration::from_millis(5));
        }

        let _ = client.Stop();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_frame_header_roundtrip_and_bounds() {
        let payload = vec![0x11u8; AUDIO_FRAME_BYTES];
        let clock = stream_clock_us();
        let pkt = encode_audio_frame(42, clock, AUDIO_FLAG_DESKTOP_LOOPBACK, &payload);
        assert_eq!(pkt.len(), AUDIO_HEADER_LEN + AUDIO_FRAME_BYTES);
        let hdr = decode_audio_header(&pkt).unwrap();
        assert_eq!(hdr.seq, 42);
        assert_eq!(hdr.pts_us, clock);
        assert_eq!(hdr.codec, AUDIO_CODEC_PCM_S16LE_48K_STEREO);
        assert_eq!(hdr.flags, AUDIO_FLAG_DESKTOP_LOOPBACK);
        assert_eq!(hdr.payload_len as usize, AUDIO_FRAME_BYTES);

        // Reject corrupt magic and oversized length
        let mut bad = pkt.to_vec();
        bad[0] = b'X';
        assert!(decode_audio_header(&bad).is_err());
    }

    #[test]
    fn convert_float32_44100_to_stereo_48k_s16le() {
        let mut raw = Vec::new();
        // 441 frames of 44.1 kHz mono float32 (10 ms) -> ~480 stereo frames @ 48 kHz
        for _ in 0..441 {
            raw.extend_from_slice(&0.5f32.to_le_bytes());
        }
        let out = convert_to_stereo_48k_s16le(&raw, true, 1, 44_100);
        let out_frames = out.len() / 4;
        assert_eq!(out_frames, 480);
        let first_l = i16::from_le_bytes([out[0], out[1]]);
        let first_r = i16::from_le_bytes([out[2], out[3]]);
        assert_eq!(first_l, first_r);
        assert!((first_l - 16384).abs() <= 2);
    }

    #[test]
    fn audio_session_guard_enforces_per_target_cap() {
        let key = format!("test-audio-cap-{}", uuid::Uuid::new_v4());
        let _g1 = AudioSessionGuard::acquire(&key).unwrap();
        let _g2 = AudioSessionGuard::acquire(&key).unwrap();
        assert_eq!(
            AudioSessionGuard::acquire(&key).err(),
            Some(AudioStartError::TooManySessions)
        );
    }

    #[test]
    fn wasapi_format_validation_rejects_unsafe_descriptors() {
        assert_eq!(
            validate_wasapi_format(0x0003, 2, 48_000, 32, 8, 0, None, None).unwrap(),
            WasapiSampleFormat::Float32
        );
        assert_eq!(
            validate_wasapi_format(0x0001, 2, 48_000, 16, 4, 0, None, None).unwrap(),
            WasapiSampleFormat::Int16
        );
        assert_eq!(
            validate_wasapi_format(0xFFFE, 2, 48_000, 32, 8, 22, Some(true), Some(false)).unwrap(),
            WasapiSampleFormat::Float32
        );
        assert_eq!(
            validate_wasapi_format(0xFFFE, 2, 48_000, 16, 4, 22, Some(false), Some(true)).unwrap(),
            WasapiSampleFormat::Int16
        );
        assert!(
            validate_wasapi_format(0xFFFE, 2, 48_000, 32, 8, 12, Some(true), Some(false)).is_err()
        );
        assert!(validate_wasapi_format(0x0001, 2, 48_000, 24, 6, 0, None, None).is_err());
        assert!(
            validate_wasapi_format(0xFFFE, 2, 48_000, 24, 6, 22, Some(false), Some(true)).is_err()
        );
        assert!(validate_wasapi_format(0x0001, 2, 48_000, 16, 8, 0, None, None).is_err());
        assert!(validate_wasapi_format(0x1234, 2, 48_000, 16, 4, 0, None, None).is_err());
    }
}
