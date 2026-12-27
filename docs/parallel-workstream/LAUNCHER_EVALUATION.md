# Modern Android Launcher Evaluation — Lawnchair, Launcher3 & AetherHome Next

**Workstream Branch:** `feature/parallel-research-integration`  
**Audited Sources:**
- `LawnchairLauncher/lawnchair` @ `b8504b85a5074803a3e0d05ec7c210748c16de30` (2026-12-27, Apache-2.0 with `GPL-2.0-or-later` transitive deps in `build.gradle`)
- Upstream AOSP `platform/packages/apps/Launcher3` (`pie-release` → `android17-release`, Apache-2.0)
- `farmerbb/Taskbar` @ `e2a00b9` (Apache-2.0)
- Current `aether-home/app/src/main/java/dev/aetherdroid/home/MainActivity.kt` (1,288-line single file)

---

## 1. Source-Code Comparison Matrix

| Feature / Criterion | AOSP `Launcher3` | `Lawnchair` (`b8504b8`) | Current `AetherHome` (v0.8.0) | **`AetherHome Next` (`prototypes/aether-home-next/`)** |
|---|---|---|---|---|
| **Codebase & Build Weight** | ~600+ Java/Kotlin files; requires full AOSP Soong tree + hidden APIs | **1,691 Java/Kotlin files** (`src/` 600 + `lawnchair/src/` 533 + `quickstep/src/` 496 + `compatLib/` 36); requires `framework-16.jar`, `SystemUI-core-16.jar`, `WindowManager-Shell-16.jar`, `rikka.refine`, `compileSdk 37` | 1 monolithic file (`MainActivity.kt`, 1,288 lines); standard Gradle `compileSdk 34` | **Clean modular Kotlin + Compose (~10 focused files)**; zero hidden APIs, standard Gradle, tiny APK |
| **Privileged Permissions** | High (Quickstep recents require platform signature) | **18+ privileged/signature permissions** (`quickstep/AndroidManifest.xml`); falls back to degraded non-Quickstep when sideloaded | Public APIs only (`QUERY_ALL_PACKAGES`) | Public APIs only (`QUERY_ALL_PACKAGES` + optional `BIND_APPWIDGET` user consent) |
| **License Hygiene** | Apache-2.0 | Apache-2.0 core, **explicitly allows `GPL_20_or_later`** (`libsu`) in `build.gradle` `licensee` block | Apache-2.0 | **100% Apache-2.0 clean-room** |
| **Adaptive Icons & Shapes** | Yes (`AdaptiveIconDrawable`) | Yes (`LawnchairIconProvider`, themed icons, shape masks) | **No** (flat bitmap draw → stark `#FFFFFF` polka dots on dark obsidian wallpaper!) | **Yes** (`AdaptiveIconEngine`: foreground/background/monochrome extraction, 4 shape masks, dark-mode soft backdrop normalization) |
| **Icon Packs (`appfilter.xml`)** | No | Yes (`lawnchair/icons/iconpack/`) | **No** | **Yes** (`IconPackParser` reading standard Nova/ADW `appfilter.xml` XML packs) |
| **App Shortcuts (Long-Press)** | Yes (`LauncherApps`) | Yes (`LawnchairShortcut` + `OptionsPopupView`) | **No** (only static Open/Pin/Move/Info/Uninstall) | **Yes** (`AppShortcutProvider` via public `LauncherApps.getShortcuts()` API + quick actions) |
| **Widgets (`AppWidgetHost`)** | Yes (`LauncherAppWidgetHost`) | Yes (`LawnchairAppWidgetHostView`) | **No** | **Yes** (`WidgetHostController` wrapping public `AppWidgetHost` + `AppWidgetManager` with tablet sizing) |
| **Custom User Folders** | Yes | Yes | **No** (1 hardcoded `System` folder only; misplaced `Switch Launcher` link in folder header!) | **Yes** (create/rename/delete custom folders, drag/assign apps, auto-dissolve empty folders, clean 2×2 preview) |
| **Drag-and-Drop Reordering** | Yes (`DragController`/`Workspace`) | Yes | **No** (manual "Move left / Move right" menu buttons) | **Yes** (grid coordinate drop resolver + swap/shift engine + pointer drag state) |
| **App Drawer & Search** | Basic alphabetical drawer | Rich fuzzy search + categories | Searchable drawer, **but** row-3 missing label bug, stark white search outline, 78% ghost bleed-through | **Fixed:** 92% frosted scrim, soft pill search bar, ranked fuzzy search (`prefix > word > substring > pkg`), 2-line non-truncating labels with fallback |
| **Landscape & Tablet UX** | Good (`InvariantDeviceProfile`) | Good (`DeviceProfileOverrides`) | Good base (`5×4`/`6×4`/`7×4`), floating glass dock | **Upgraded:** responsive tablet/landscape breakpoints, keyboard & DPAD/controller focus navigation, customizable dock, multi-page workspaces |
| **Android Version Support** | Coupled per AOSP release | Quickstep locked to API 35–37; fallback API 26+ | API 26–36 (Android 8–16) | **API 26–36 (Android 9–16 single APK!)** |

---

## 2. Engineering Decision: Option C (Hybrid) with Modular `AetherHome Next`

We **REJECT** forking full Lawnchair into AetherDroid's desktop/guest repo because maintaining 1,691 Java/Kotlin files coupled to prebuilt `framework-16.jar` / `SystemUI-core-16.jar`, hidden API reflection bypasses (`rikka.refine`), 18+ privileged permissions, and `GPL-2.0-or-later` dependencies would massively slow releases and break across our Android 9–16 multi-version targets.

Instead, we recommend **Option C (Hybrid)**:
1. **Keep stock AOSP `Launcher3`** inside full source-built `AetherOS` images purely as an OS-level fallback (already reachable via `Settings.ACTION_HOME_SETTINGS`).
2. **Preserve existing `aether-home/` untouched** on `main` until `AetherHome Next` reaches visual & live-guest sign-off.
3. **Ship `prototypes/aether-home-next/`** as our clean, modular, public-API Kotlin + Jetpack Compose tablet launcher fixing every single defect observed in our v0.6.0/v0.8.0 Visual Design Review, backed by automated JVM unit tests (`WorkspaceRepositoryTest`, `IconPackParserTest`, `SearchRankerTest`)!
