# Remote Streaming Research — scrcpy, Sunshine, Moonlight & RustDesk vs AetherLink

**Workstream Branch:** `feature/parallel-research-integration`  
**Audited Sources (Pinned Commits & Licenses):**
- `Genymobile/scrcpy` @ `04ef9f6` (**Apache-2.0**)
- `barry-ran/QtScrcpy` @ `b018bec` (**Apache-2.0**)
- `SunshineStream/Sunshine` @ `a8168c2` (**GPL-3.0** — **architecture/concepts ONLY, zero code copied**)
- `moonlight-stream/moonlight-android` @ `ac38957` (**GPL-3.0** — **architecture/concepts ONLY, zero code copied**)
- `rustdesk/rustdesk` @ `8cf2266` (**AGPL-3.0** — **architecture/concepts ONLY, zero code copied**)
- AetherLink v0.8.0: `crates/aetherdroid-link/src/{lib.rs,annexb.rs}`, `crates/aetherdroid-daemon/src/stream.rs`, `aetherlink-android/.../H264StreamPlayer.kt`

---

## 1. Pipeline Bottleneck Audit: AetherLink v0.8.0 vs Best-in-Class Open Source

| Stage | Current AetherLink v0.8.0 | Best-in-Class Open-Source Pattern (Verified in Source) | Concrete Gap & Upgrade Target |
|---|---|---|---|
| **Android Frame Capture** | `EmulatorGrpcClient::stream_screenshot_mmap` (`ImageTransport::MMAP`) + `ffmpeg.exe` pipe; fallback `adb exec-out screenrecord --time-limit 180` | **scrcpy (`ScreenCapture.java` + `SurfaceEncoder.java`)**: zero-copy `VirtualDisplay`/`SurfaceControl` → `MediaCodec.createInputSurface()`; **Primary Agent's `AetherShmReader`**: `<1 ms` lock-free Win32 SHM ring | Feed `AetherShmReader` directly into host GPU encoder (eliminating gRPC + FFmpeg stdin raw-RGBA pipe copy) and support persistent `scrcpy`-style virtual-display capture for ReDroid/real phones. |
| **Desktop Capture & Encode** | `stream.rs`: `ddagrab` + **`hwdownload,format=bgra,scale=...,format=nv12`** → `h264_amf`/`nvenc`/`qsv` (`async_depth=1`, `bf=0`) | **Sunshine**: DXGI Desktop Duplication texture stays on GPU surface directly into AMF/NVENC/QSV/VAAPI — **zero GPU→CPU→GPU `hwdownload` copy!** | Eliminate `hwdownload` in next streaming phase by passing D3D11/DXGI hardware surfaces directly into the hardware encoder (`ddagrab` + `scale_vaapi`/`vpp_qsv`/`scale_cuda` or native DXGI→AMF/NVENC). |
| **Audio Streaming** | **MISSING** (no host or guest audio track in AetherLink!) | **Sunshine (`src/audio.cpp`)**: 48 kHz stereo `OPUS_APPLICATION_RESTRICTED_LOWDELAY` CBR 96–128 kbps; **scrcpy (`AudioPlaybackCapture.java`)**: Android 13+ `AudioPolicy` `ROUTE_FLAG_LOOP_BACK` → Opus | Add framed **Opus 48 kHz stereo 10/20 ms** track with bounded drop-oldest jitter buffer (`60 ms` start, `250 ms` max cap per `AndroidBox/mirror.py:55-56`!) — implemented in `aetherdroid-remote-proto`. |
| **Congestion Control & Loss Recovery** | Static HTTP/TCP chunked Annex-B stream (head-of-line blocking under packet loss); `StreamQualityProfile::adapt()` exists in `aetherdroid-link` but is not wired to a live control feedback loop | **Sunshine (`src/stream.cpp`)**: `IDX_LOSS_STATS`, `IDX_REQUEST_IDR_FRAME`, `IDX_INVALIDATE_REF_FRAMES`, Reed-Solomon FEC; **RustDesk (`src/kcp_stream.rs`)**: KCP-over-UDP framed transport + `peer_silent_for()` liveness | Implement live EWMA RTT/loss **AIMD congestion controller + throttled `RequestIdr` + tier hysteresis** (implemented in `aetherdroid-remote-proto`) over WS/UDP control channel. |
| **Android Hardware Decode & Recovery** | `H264StreamPlayer.kt`: `MediaCodec` + `KEY_LOW_LATENCY=1` (API 30+), 3s timeout fallback, 800ms EOF reconnect | **Moonlight (`MediaCodecHelper.java` + `MediaCodecDecoderRenderer.java`)**: `KEY_OPERATING_RATE = Short.MAX_VALUE`, `KEY_PRIORITY = 0`, vendor low-latency keys, 2-frame `Choreographer` pacing, `CodecException` `FLUSH → RESTART → RESET` state machine | Apply public Android `MediaFormat` low-latency keys (`KEY_OPERATING_RATE`, `KEY_PRIORITY`) immediately + clean-room `CodecRecoveryStateMachine` (implemented in `aetherdroid-remote-proto`). |
| **Bluetooth Controllers & Input** | Touch + virtual gamepad + Win32 FFI desktop mouse/key (`0.79 ms`) | **Moonlight (`ControllerHandler.java`)** & **Sunshine (`IDX_INPUT_DATA` / `IDX_RUMBLE_DATA`)**: packed binary gamepad state (buttons, sticks, triggers, rumble) | Add compact binary `GamepadFrame` / `PointerFrame` / `KeyFrame` wire protocol (`aetherdroid-remote-proto`) feeding directly into `aetherdroid-gaming` or Android guest `virtio-input`! |
| **Multi-Instance Monitoring** | Live 2×/3× thumbnail polling in AetherLink Mobile | Adaptive low-FPS (`2–5 FPS`) keyframe-only preview tiles per visible instance, scaling up to 60 FPS only when focused | Add `StreamTier::ThumbnailTile { fps: 4, width: 480 }` to `RemoteSessionProvider` to keep 6–12 monitored AFK instances under 3 Mbps total! |
| **Self-Hosted Relay & Secure Sharing** | `AetherLinkService`: 6-digit pairing, 256-bit SHA-256 token, RBAC (`Viewer`/`Controller`/`Admin`), per-instance scope, nonce replay guard, rate limit, `LinkConfig::{relay_url, stun_servers}` fields unused | **RustDesk (`src/rendezvous_mediator.rs`)**: `REPORTED_RELAYS` bounded LRU (32 entries, 600s TTL) preventing SSRF / forged relay redirection; explicit NAT punch → relay fallback | Implement clean-room Apache-2.0 **`RelayAllowlist`** (TTL-bounded reported relay verifier + host CIDR denylist) in `aetherdroid-remote-proto`, layered behind `AetherLinkService`'s RBAC! |

---

## 2. Reusable Clean-Room Prototype (`parallel-crates/aetherdroid-remote-proto`)

Without touching the primary agent's active `crates/aetherdroid-daemon/src/stream.rs`, we implemented and tested **`aetherdroid-remote-proto`** (100% Apache-2.0 clean-room Rust) implementing `aetherdroid_contracts::RemoteSessionProvider`:
1. **`AdaptiveBitrateController`:** EWMA RTT + loss tracking, AIMD bitrate adjustment (`1,500–20,000 kbps`), hysteresis preventing tier ping-pong, and cooldown-throttled `RequestIdr` signaling.
2. **`OpusAudioJitterBuffer`:** 48 kHz stereo 10/20 ms packet framing with sequence reordering, PLC (Packet Loss Concealment) gap signaling, `60 ms` startup target, and `250 ms` drop-oldest cap to eliminate audio/video drift.
3. **`DecoderRecoveryMachine`:** Deterministic state machine (`Streaming` → `FlushDecoder` → `RequestIdr` → `RestartDecoder` → `ReconnectBackoff` → `Failed`) with bounded retry cap and latency metrics.
4. **`BinaryControlCodec`:** Zero-allocation compact binary framing for `GamepadState`, `PointerInput`, `KeyInput`, `LossStats`, and `IdrRequest` (round-trip tested with latency timestamp echo).
5. **`RelayAllowlist`:** Bounded TTL allowlist (default 32 relays, 600s TTL) rejecting unadvertised/forged relay redirections and loopback/metadata SSRF targets!
