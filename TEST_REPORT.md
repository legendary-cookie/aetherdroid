# TEST_REPORT.md — AetherDroid v0.3.0 Verification Report

| Gate | Command / Script | Exit Code | Observed Evidence |
|---|---|---:|---|
| **Formatter & Clippy** | `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings` | `0` | 0 warnings across 12 crates |
| **Rust Unit + WHPX + AetherLink Tests** | `cargo test --workspace` | `0` | **21 / 21 passed** |
| **AetherLink Android APK Build** | `gradle assembleDebug --no-daemon` | `0` | `app-debug.apk` (8.34 MB, SHA-256 `339C7F27E93C6B1C...`) |
| **Live 2-Instance Scaling + 10-APK + Remote Controls Suite** | `tests/v030_full_validation.ps1` | `0` | 2 simultaneous Android 14 VMs booted (`24.34 MB` daemon RSS), 10/10 signed APKs passed (`0 crashes`, `gfxinfo` p50 `17–44 ms`), remote key/clipboard/file transfer + plugin sandbox + bootstrap status passed |
| **REA Binary Hardening Audit** | `npx -y rea-agents@7.2.0 inspect-binary-hardening` | `0` | `aetherdroidd.exe` & `aetherdroid.exe`: ASLR + HEVA + NX + **CFG=enabled** |
| **Secret Scan** | `gitleaks dir . --redact --no-banner` | `0` | 0 leaks found |
| **v0.3.0 Portable Distribution** | `packaging/build_package.ps1 -Version 0.3.0` | `0` | Bundles `aetherdroidd.exe`, `aetherdroid.exe`, 22-screen UI, `bootstrap_runtime.ps1`, `AetherLink-0.3.0.apk`, and docs |
