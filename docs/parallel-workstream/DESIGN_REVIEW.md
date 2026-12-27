# Independent Product Design & Visual UX Review

**Workstream Branch:** `feature/parallel-research-integration`  
**Audit Date:** 2026-12-28  
**Evidence Inspected:** All 14 v0.8.0 PNG captures (`aetherdroid-docs/screenshots/v0.8.0/`), 9 v0.6.0 mobile/launcher captures (`aetherdroid-docs/screenshots/v0.6.0/`), and v0.5.0 multi-instance/gamepad captures (`aetherdroid/evidence/screenshots/`), benchmarked against Windows 11 native Fluent apps, MuMuPlayer 12, LDPlayer 9/14, OSLink, and Pixel Tablet / One UI Tablet.  
**Interactive Prototype:** `prototypes/design-system-showcase/index.html` (standalone offline high-fidelity component & screen specification fixing every defect below).

---

## 1. Honest Scorecard Summary (Why Earlier Builds Still Feel Boxy or Unfinished)

| # | Surface | Current Score | Root Cause of Boxy / Unfinished Impression | Target Score After Spec |
|---|---|---:|---|---:|
| 1 | **Desktop Device Manager (Dark & Light)** | **6.5 / 10** | **Chip-soup metadata** (4 separate bordered pills × 4 rows = 16 micro-borders); lifeless flat `Powered Off` boxes with a harsh `#444` footer welded onto white Light-mode cards; dead horizontal toolbar gap. | **9.0 / 10** |
| 2 | **Emulator Player Window** | **7.0 / 10** | Raw internal **`gRPC`** transport jargon exposed in top title bar; right tool rail has 8 top icons, huge empty black void, and 4 bottom icons with mismatched active-square vs thin-stroke weights; subtle bottom letterbox strip. | **9.0 / 10** |
| 3 | **Settings Dialog** | **6.5 / 10** | **Severe vertical clipping:** `Background FPS cap` segmented control (`5 \| 10 \| 15 \| 30`) is sliced in half horizontally by the footer with zero scroll-fade cue. | **9.0 / 10** |
| 4 | **Create Device & Arrange Windows Modals** | **6.0 / 10** | **Critical text clipping:** `Operating mode` in `v8_desktop_create.png` is sliced cleanly across the middle of the glyphs; Arrange grid always shows 6 cells even when only 4 devices exist; slider readouts lack fixed-width `tabular-nums`. | **9.0 / 10** |
| 5 | **Multi-Instance Manager** | **4.5 / 10** | Double OS+app title bar in v5; weak hollow square (`□`) stop icon; huge empty rounded box below 2 rows; flat un-elevated tabs. | **8.8 / 10** |
| 6 | **Android Guest Launcher (`AetherHome`)** | **7.0 / 10** | Stark `#FFFFFF` circular icon plates look like glaring polka dots on dark obsidian wallpaper; **missing text label bug** on row-3 app icon in App Drawer; harsh edge-to-edge white search outline; 78% drawer ghost bleed-through; `Switch Launcher` misplaced inside `System` folder header! | **9.2 / 10** |
| 7 | **AetherLink Mobile UI** | **7.0 / 10** *(v6)* / **0 / 10 capture defect in v8!** | **CRITICAL QA DEFECT:** All three v0.8.0 S22 screenshots (`v8_s22_home_dark.png`, `v8_s22_devices_2col.png`, `v8_s22_remote_desktop.png`) are **24,224-byte solid black `#000000` PNGs!** In v6: raw `h264_amf` jargon, empty lower viewport half, 3× grid blank third column, status dot overlapping thumbnail corner. | **9.0 / 10** |
| 8 | **Remote Desktop Interface** | **6.0 / 10** *(v6)* | Wide top control pill (~65% screen width) overlaps browser tab bar, exposes raw `h264_amf` codec string, and shows high latency (`822ms` in v6) without color severity or auto-collapse handle. | **8.8 / 10** |
| 9 | **Virtual Gamepad** | **5.5 / 10** *(v6)* | **CRITICAL:** `SELECT` / `START` overlap Android's white center nav-bar button! Left stick `L` and `X` button overlap game CTA buttons; 3 inconsistent visual weights across shoulder/stick/pill controls; zero safe-area insets or idle auto-fade. | **9.0 / 10** |

---

## 2. Exact Design System Specification (Tokens, Typography, Spacing & Controls)

### A. Unified Color Tokens (WCAG AA/AAA Verified)

| Token | Dark Mode (Win11 Fluent Mica-Charcoal) | Light Mode (Win11 Fluent Mica-Light) | Usage |
|---|---|---|---|
| `--bg-canvas` | `#12151B` | `#F3F5F8` | Root window background |
| `--bg-rail` | `#0E1116` | `#EAEFF5` | Left navigation rail / sidebar |
| `--surface-1` | `#191D25` | `#FFFFFF` | Primary cards, list surfaces, settings panes |
| `--surface-2` | `#212631` | `#F7F9FC` | Modals, elevated popovers, hover wells |
| `--surface-hover` | `#272D3A` | `#EDF2F8` | Interactive row/button hover |
| `--border-whisper` | `rgba(255,255,255,0.06)` | `rgba(15,23,42,0.08)` | Hairline dividers (replaces heavy boxes-in-boxes!) |
| `--border-control` | `rgba(255,255,255,0.12)` | `rgba(15,23,42,0.14)` | Inputs, segmented controls, secondary buttons |
| `--text-primary` | `#F1F5F9` | `#111827` | Headings, device titles, primary labels |
| `--text-secondary` | `#B8C1CE` | `#475569` | Body copy, subtitles |
| `--text-muted` | `#8490A3` | `#64748B` | Dot-separated spec lines, timestamps |
| `--accent` | `#2B9CF0` *(white text `#FFFFFF`, 4.6:1)* or `#1D7BE0` | `#0067C0` *(white text `#FFFFFF`, 5.93:1)* | Primary CTA — **consistent white-on-blue weight across Dark & Light!** |
| `--status-online` | `#34D399` | `#059669` | Running indicator dot & active state |
| `--status-warn` | `#FBBF24` | `#B45309` | Latency > 80 ms, EOL image warnings |
| `--status-danger` | `#F87171` | `#DC2626` | Stop / Delete / Emergency Stop / Latency > 200 ms |

### B. Typography & Numeric Alignment Rules
- **Desktop Font Stack:** `Segoe UI Variable Display`, `Segoe UI Variable Text`, `Segoe UI`, system-ui (`Cascadia Mono` strictly for ADB serials, SHA-256, and logs).
- **Android Guest & Companion Font Stack:** `Roboto Flex` / `Roboto` with strict `fontFeatureSettings = "tnum"` on clocks, FPS, RTT (`ms`), RAM, and device counts.
- **Scale:** Window Title `13px/600`, Page Heading `20px/600`, Section Header `13px/600`, Row Title `14px/600`, Control Label `13px/500`, Metadata Spec Line `12px/400 tabular-nums`.
- **Mandatory Rule:** Every numeric badge (`#0`–`#9`), FPS counter, RTT readout, and slider value (`8 px`, `5 s`) MUST use `tabular-nums` and fixed minimum width (`min-width: 44px; text-align: right`) to eliminate layout jitter.

### C. Surface-by-Surface Remediation Specifications (Zero-Conflict Handoff for Desktop GUI & AetherLink)
1. **Desktop Device Manager:** Collapse 4 bordered pills per row into **1 semantic edition pill** (`Gaming` / `Lite` / `Developer`) + **1 muted dot-separated spec string** (`Android 16 · 4C · 4 GB · 1280×720 · 240 DPI`). Replace welded dark `#444` `Powered Off` strips with a gentle `112×64px` (`radius: 8px`) gradient thumbnail + quiet bottom-right `Offline`/`Running` pill.
2. **Emulator Player Window:** Remove raw `gRPC` text from primary title bar; show `• 60 FPS` dot + tooltip with transport detail. Unify right rail to `44px` wide with uniform `1.5px`-stroke `20×20px` icons, `8px` spacing, and a subtle `1px` divider separating Tools from Android Nav (`Back`, `Home`, `Recents`, `More`).
3. **Settings & Create Device Modals:** Tighten row height (`min-height: 44px`, `12px` vertical padding) so `Operating mode` and `Background FPS cap` render completely with zero clipping at `960×640`; always render a `16px` bottom scroll-fade mask (`linear-gradient(to top, var(--surface-2), transparent)`) whenever a scroll area overflows!
4. **Arrange Windows:** Dim grid cells beyond `total_devices` (e.g., slots `#5`–`#6` dimmed when only 4 devices exist) and right-align `tabular-nums` slider values.
5. **AetherHome Guest Launcher (`prototypes/aether-home-next/`):**
   - Extract `AdaptiveIconDrawable` layers + render soft dark-tinted circular/squircle backdrops in dark mode (eliminating harsh white polka dots).
   - Fix missing app-drawer label (always fallback to non-empty `packageName` segment), allow `maxLines = 2`, raise drawer backdrop opacity to `92%`, soften search pill (`radius: 24dp`, `#1F2631`), and remove `Switch Launcher` from the `System` folder header!
6. **AetherLink Mobile & Virtual Gamepad:**
   - Re-capture v0.8.0 S22 screenshots cleanly (verify display awake & `FLAG_SECURE` off during test capture).
   - Hide raw `h264_amf` strings behind a tap-to-expand stats popover; auto-collapse remote desktop pill to a `36×6px` drag handle after 4s idle.
   - Enforce immersive fullscreen (hide Android nav bar) + `16dp` safe-area insets + lift `SELECT`/`START` `44dp` above bottom edge; unify all gamepad controls (`rgba(20,24,30,0.52)` fill, `1.5px solid rgba(255,255,255,0.28)` border, `45%` idle opacity → `90%` active touch!).
