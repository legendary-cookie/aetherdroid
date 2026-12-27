# TEST_REPORT.md — Complete Verification Report (v0.2.0)

| Check | Command | Exit Code | Observed Result |
|---|---|---:|---|
| **Rust Formatter** | `cargo fmt --all -- --check` | `0` | Clean |
| **Clippy Lint Gate** | `cargo clippy --workspace --all-targets -- -D warnings` | `0` | 0 warnings across all **12 crates** |
| **Unit + Hardware WHPX + AetherLink Tests** | `cargo test --workspace` | `0` | **21 / 21 passed** (incl. live AMD-V/WHPX guest execution & AetherLink RBAC/replay/revocation) |
| **CFG-Hardened Release Build** | `cargo build --release --workspace` | `0` | LTO + Control Flow Guard (`/guard:cf`) |
| **Live Daemon + UI + Security E2E** | `tests/e2e_daemon_test.ps1` | `0` | **10 / 10 passed** |
| **Live Full Android 14 Boot + GPU + 4-APK + AetherLink E2E** | `tests/live_android14_e2e.ps1` | `0` | **Booted Android 14 (43.94 s)**, verified **AMD RX 9070 XT OpenGL ES 3.1 + Vulkan**, installed & launched 4 real APKs (`0 crashes`, visually verified screenshots), verified AetherLink pairing & revocation |
| **REA Binary Hardening Audit** | `npx -y rea-agents@7.2.0 inspect-binary-hardening` | `0` | `aetherdroidd.exe` & `aetherdroid.exe`: ASLR + HEVA + NX + **CFG=enabled** |
| **Secret Scan** | `gitleaks dir . --redact --no-banner` | `0` | 0 leaks found |
| **Portable Distribution Package** | `packaging/build_package.ps1` | `0` | Verified `.zip` + `.sha256` |
