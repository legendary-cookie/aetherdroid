# Native Graphics Optimization Roadmap (SHM v2 -> Zero-Copy)

## Current Baseline
- **Path**: Guest VirtIO-GPU -> `crosvm.exe` (`backend=2d` or `backend=gfxstream` scanout readback) -> Win32 Named Shared Memory v2 (`Local\AetherDroidFB_*`, quad-buffered seqlock, Owner-only SDDL DACL) -> `AetherShmReader` -> `eframe`/`egui` texture upload.
- **Benefits**: Eliminates ADB `screencap` polling, provides <1 ms event-driven wakeups (`SetEvent` + `WaitForSingleObject`), and works identically for `backend=2d` and `backend=gfxstream`.

## Next Optimization Stages
1. **Dirty-Region Updates (SHM v3)**: Extend `ShmSlotHeader` with `(dirty_x, dirty_y, dirty_w, dirty_h)` so partial UI updates copy only damaged scanlines.
2. **GPU Texture Sharing (Zero-Copy)**:
   - On `gfxstream` + `vulkan_display` / D3D11: export a `DXGI` shared handle (`IDXGIResource1::CreateSharedHandle` / `VK_KHR_external_memory_win32`) per swapchain image, synchronized via `IDXGIKeyedMutex` or timeline semaphores.
   - `aetherdroid-gui` imports the shared handle directly into its `glow` / `wgpu` / D3D11ANGLE presenter, eliminating all GPU->CPU readback and CPU->GPU texture uploads.
3. **Adaptive Frame Pacing & Background Throttling**:
   - Foreground windows wake immediately on `SetEvent` up to `fps_limit`.
   - Unfocused/minimized windows throttle readback/upload to `bg_fps` (default 15 FPS) or pause in `AfkHeadless` mode.
