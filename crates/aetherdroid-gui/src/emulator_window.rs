//! Independent Native OS Emulator Window (`show_viewport_immediate`) — v0.6.0.
//! Features:
//! - Single clean frameless native Win32 window per running Android instance (no duplicate OS title bar!)
//! - Zero duplicate bottom Android navigation bar (Android display dominates ~95% of window)
//! - Real-time H.264 stream decoding via FFmpeg pipe to raw RGBA frames (with instant JPEG bootstrap)
//! - Scaling modes (Fit / Native 1:1 / Integer / Fill), Always-on-Top pin, collapsible/repositionable toolbar,
//!   two-column More Tools flyout, and drag-and-drop Keymapping Editor.

use crate::client::{ApiClient, InstanceView};
use crate::components::fluent_slider_f32;
use crate::icons::{paint_icon, Icon};
use crate::theme::Palette;
use crate::widgets::{
    accent_btn, handle_frameless_resize, icon_ghost_btn, secondary_btn, win_control_btn,
};
use aetherdroid_contracts::{InputCommand, TouchPhase};
use aetherdroid_gaming::{
    Control, ControlKind, GenreTemplate, KeymapEngine, KeymapLayout, MacroRecorder,
    XInputGamepadPoller,
};
use egui::{
    Color32, ColorImage, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Vec2,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::io::Read;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarSide {
    Right,
    Left,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    Fit,
    Native,
    Integer,
    Fill,
}

impl ScaleMode {
    pub fn label(self) -> &'static str {
        match self {
            ScaleMode::Fit => "Fit",
            ScaleMode::Native => "1:1",
            ScaleMode::Integer => "Int",
            ScaleMode::Fill => "Fill",
        }
    }

    pub fn next(self) -> Self {
        match self {
            ScaleMode::Fit => ScaleMode::Native,
            ScaleMode::Native => ScaleMode::Integer,
            ScaleMode::Integer => ScaleMode::Fill,
            ScaleMode::Fill => ScaleMode::Fit,
        }
    }
}

/// Exact aspect-preserving display rect computation for Fit / Native / Integer / Fill modes.
pub fn compute_display_rect(avail: Rect, tex_size: Vec2, mode: ScaleMode) -> Rect {
    let tw = tex_size.x.max(1.0);
    let th = tex_size.y.max(1.0);
    let scale = match mode {
        ScaleMode::Fit => (avail.width() / tw).min(avail.height() / th),
        ScaleMode::Native => 1.0_f32.min(avail.width() / tw).min(avail.height() / th),
        ScaleMode::Integer => {
            let s = (avail.width() / tw).min(avail.height() / th);
            if s >= 1.0 {
                s.floor().max(1.0)
            } else {
                s
            }
        }
        ScaleMode::Fill => (avail.width() / tw).max(avail.height() / th),
    };
    Rect::from_center_size(avail.center(), Vec2::new(tw * scale, th * scale))
}

pub struct LiveStreamBuffer {
    pub latest_frame: Option<ColorImage>,
    pub fps: f32,
    pub stream_mode: String, // "H.264" | "JPEG"
    pub dirty: bool,
}

pub struct EmulatorWindowState {
    pub instance_id: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub toolbar_side: ToolbarSide,
    pub scale_mode: ScaleMode,
    pub always_on_top: bool,
    pub show_more_tools: bool,
    pub keymap_mode: bool,
    pub keymap_active: bool,
    pub aim_locked: bool,
    pub fullscreen: bool,
    pub sync_all: bool,
    pub muted: bool,
    pub overlay_opacity: f32,
    pub selected_pin: Option<usize>,
    pub mouse_sensitivity: f32,
    pub gamepad_deadzone: f32,
    pub keymap_status: String,
    pub sync_followers: Vec<String>,
    pub keymap_layout: KeymapLayout,
    pub keymap_engine: KeymapEngine,
    pub xinput: XInputGamepadPoller,
    pub last_xinput_buttons: u16,
    pub last_xinput_axes: (i16, i16, i16, i16),
    pub last_xinput_triggers: (u8, u8),
    pub xinput_seq: u32,
    pub macro_recorder: MacroRecorder,
    pub drag_start: Option<(i32, i32, Instant)>,
    pub tex: Option<TextureHandle>,
    pub stream_buf: Arc<Mutex<LiveStreamBuffer>>,
    pub stop_flag: Arc<AtomicBool>,
    pub was_focused: bool,
}

impl Drop for EmulatorWindowState {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

pub enum EmulatorAction {
    CloseWindow,
    OpenSettings(String),
    OpenApksTab,
    OpenRemoteTab,
    OpenMacrosTab,
    SaveScreenshot(String, String),
    OpenSharedFolder(String),
    ApiPost(String, Option<Value>, String),
}

impl EmulatorWindowState {
    pub fn open(inst: &InstanceView, client: ApiClient) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stream_buf = Arc::new(Mutex::new(LiveStreamBuffer {
            latest_frame: None,
            fps: 0.0,
            stream_mode: "Connecting".into(),
            dirty: false,
        }));

        let id = inst.config.id.to_string();
        let w = inst.config.display.width.clamp(360, 1280);
        let h = inst.config.display.height.clamp(360, 1280);
        let buf_bg = stream_buf.clone();
        let stop_bg = stop_flag.clone();
        let id_bg = id.clone();

        // Spawn dedicated H.264-to-RGB live decoder worker (falls back to fast JPEG if ffmpeg unavailable)
        std::thread::spawn(move || {
            run_stream_worker(client, id_bg, w, h, buf_bg, stop_bg);
        });

        let mut keymap_layout = KeymapLayout::from_template(GenreTemplate::Shooter);
        keymap_layout.name = format!("{} Profile", inst.config.name);
        let mut keymap_engine = KeymapEngine::new();
        keymap_engine.load_controls(keymap_layout.controls.clone());

        Self {
            instance_id: id,
            title: inst.config.name.clone(),
            width: inst.config.display.width,
            height: inst.config.display.height,
            toolbar_side: ToolbarSide::Right,
            scale_mode: ScaleMode::Fit,
            always_on_top: false,
            show_more_tools: false,
            keymap_mode: false,
            keymap_active: true,
            aim_locked: false,
            fullscreen: false,
            sync_all: false,
            muted: false,
            overlay_opacity: 0.65,
            selected_pin: None,
            mouse_sensitivity: 1.0,
            gamepad_deadzone: 0.15,
            keymap_status: String::new(),
            sync_followers: Vec::new(),
            keymap_layout,
            keymap_engine,
            xinput: XInputGamepadPoller::new(),
            last_xinput_buttons: 0,
            last_xinput_axes: (0, 0, 0, 0),
            last_xinput_triggers: (0, 0),
            xinput_seq: 0,
            macro_recorder: MacroRecorder::default(),
            drag_start: None,
            tex: None,
            stream_buf,
            stop_flag,
            was_focused: true,
        }
    }

    /// Render this instance as a TRUE separate native Win32 OS window!
    /// Returns a Vec of ordered actions so focus-loss, Emergency Stop, and simultaneous keymap
    /// commands can NEVER overwrite or silently discard one another (P1-05/P1-06).
    pub fn show_viewport(&mut self, ctx: &egui::Context, p: &Palette) -> Vec<EmulatorAction> {
        let vp_id = egui::ViewportId::from_hash_of(("aether_emu_win", &self.instance_id));
        let win_w = if self.width >= self.height {
            1020.0
        } else {
            520.0
        };
        let win_h = if self.width >= self.height {
            620.0
        } else {
            820.0
        };
        let builder = egui::ViewportBuilder::default()
            .with_title(format!("AetherDroid — {}", self.title))
            .with_decorations(false)
            .with_inner_size([win_w, win_h])
            .with_min_inner_size([420.0, 320.0]);

        let mut actions: Vec<EmulatorAction> = Vec::new();
        ctx.show_viewport_immediate(vp_id, builder, |vctx, _class| {
            handle_frameless_resize(vctx);
            let mut closing = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                self.drag_start = None;
                self.aim_locked = false;
                let _ = self.keymap_engine.release_all(self.width, self.height);
                actions.push(EmulatorAction::ApiPost(
                    format!("/api/v1/instances/{}/release-inputs", self.instance_id),
                    None,
                    String::new(),
                ));
                actions.push(EmulatorAction::CloseWindow);
                return;
            }
            // Automatically release active touches/keys if window loses OS focus (prevents stuck inputs!)
            let is_focused = vctx.input(|i| i.viewport().focused.unwrap_or(true));
            if self.was_focused && !is_focused {
                self.drag_start = None;
                self.aim_locked = false;
                let _ = self.keymap_engine.release_all(self.width, self.height);
                actions.push(EmulatorAction::ApiPost(
                    format!("/api/v1/instances/{}/release-inputs", self.instance_id),
                    None,
                    String::new(),
                ));
            }
            self.was_focused = is_focused;
            // Emergency Stop shortcut (Ctrl+Shift+Escape): release all held keymap slots & inputs!
            let emergency_triggered = vctx.input(|i| {
                i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Escape)
            });
            if emergency_triggered {
                self.drag_start = None;
                self.aim_locked = false;
                let _ = self.keymap_engine.release_all(self.width, self.height);
                actions.push(EmulatorAction::ApiPost(
                    format!("/api/v1/instances/{}/release-inputs", self.instance_id),
                    None,
                    "Emergency Stop: all inputs released".into(),
                ));
            }
            if vctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::K)) {
                self.keymap_active = !self.keymap_active;
                if !self.keymap_active {
                    self.aim_locked = false;
                    let _ = self.keymap_engine.release_all(self.width, self.height);
                    actions.push(EmulatorAction::ApiPost(
                        format!("/api/v1/instances/{}/release-inputs", self.instance_id),
                        None,
                        "Keymap temporarily disabled (Ctrl+K)".into(),
                    ));
                }
            }
            if vctx.input(|i| i.key_pressed(egui::Key::F11)) {
                self.fullscreen = !self.fullscreen;
                vctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
            }
            if vctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                if self.show_more_tools {
                    self.show_more_tools = false;
                } else if self.keymap_mode {
                    self.keymap_mode = false;
                }
            }

            // Pull latest decoded frame from H.264/JPEG worker
            let (fps, mode) = {
                let mut g = self.stream_buf.lock();
                if g.dirty {
                    if let Some(img) = g.latest_frame.take() {
                        match &mut self.tex {
                            Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                            None => {
                                self.tex = Some(vctx.load_texture(
                                    format!("emu_live_{}", self.instance_id),
                                    img,
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        }
                    }
                    g.dirty = false;
                }
                (g.fps, g.stream_mode.clone())
            };

            // 1. Single Clean 36px Frameless Title Bar (quiet bottom hairline, NO 4-sided box!)
            egui::TopBottomPanel::top("emu_top")
                .exact_height(36.0)
                .frame(
                    egui::Frame::new()
                        .fill(p.rail)
                        .inner_margin(egui::Margin::symmetric(10, 3)),
                )
                .show(vctx, |ui| {
                    let tr = ui.max_rect();
                    ui.painter().line_segment(
                        [Pos2::new(tr.left() - 10.0, tr.bottom() + 3.0), Pos2::new(tr.right() + 10.0, tr.bottom() + 3.0)],
                        Stroke::new(1.0, p.divider),
                    );
                    ui.horizontal_centered(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint_icon(ui.painter(), ir, Icon::BrandA, p.accent);
                        ui.label(RichText::new(&self.title).strong().size(13.0).color(p.text));
                        ui.add_space(6.0);
                        let fps_txt = if fps > 0.5 {
                            format!("{fps:.0} FPS · {mode}")
                        } else {
                            mode.clone()
                        };
                        ui.label(RichText::new(fps_txt).monospace().size(11.0).color(p.muted));

                        // Draggable middle spacer (native window drag + double-click maximize)
                        let drag_w = (ui.available_width() - 245.0).max(24.0);
                        let (_dr, drag_resp) =
                            ui.allocate_exact_size(Vec2::new(drag_w, 28.0), Sense::click_and_drag());
                        if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                            vctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                        }
                        if drag_resp.double_clicked() {
                            let is_max = vctx.input(|i| i.viewport().maximized.unwrap_or(false));
                            vctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if win_control_btn(ui, p, Icon::Close, true, "Close window").clicked() {
                                closing = true;
                                self.drag_start = None;
                                self.aim_locked = false;
                                let _ = self.keymap_engine.release_all(self.width, self.height);
                                actions.push(EmulatorAction::ApiPost(
                                    format!("/api/v1/instances/{}/release-inputs", self.instance_id),
                                    None,
                                    String::new(),
                                ));
                                actions.push(EmulatorAction::CloseWindow);
                            }
                            if win_control_btn(ui, p, Icon::Maximize, false, "Maximize / Restore")
                                .clicked()
                            {
                                let is_max =
                                    vctx.input(|i| i.viewport().maximized.unwrap_or(false));
                                vctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                            }
                            if win_control_btn(ui, p, Icon::Minimize, false, "Minimize").clicked() {
                                vctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                            }
                            ui.add_space(4.0);
                            if icon_ghost_btn(
                                ui,
                                p,
                                Icon::Pin,
                                self.always_on_top,
                                "Always on top",
                            )
                            .clicked()
                            {
                                self.always_on_top = !self.always_on_top;
                                vctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                                    if self.always_on_top {
                                        egui::WindowLevel::AlwaysOnTop
                                    } else {
                                        egui::WindowLevel::Normal
                                    },
                                ));
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(self.scale_mode.label())
                                            .size(11.0)
                                            .color(p.text_sec),
                                    )
                                    .fill(p.surface)
                                    .corner_radius(CornerRadius::same(5)),
                                )
                                .on_hover_text("Cycle display scaling (Fit / 1:1 / Integer / Fill)")
                                .clicked()
                            {
                                self.scale_mode = self.scale_mode.next();
                            }
                            if icon_ghost_btn(
                                ui,
                                p,
                                Icon::Sliders,
                                self.toolbar_side == ToolbarSide::Hidden,
                                "Cycle toolbar position (Right / Left / Hidden)",
                            )
                            .clicked()
                            {
                                self.toolbar_side = match self.toolbar_side {
                                    ToolbarSide::Right => ToolbarSide::Left,
                                    ToolbarSide::Left => ToolbarSide::Hidden,
                                    ToolbarSide::Hidden => ToolbarSide::Right,
                                };
                            }
                        });
                    });
                });

            // 2. Thin 42px Collapsible & Repositionable Icon Toolbar (NO duplicate bottom Android bar!)
            if self.toolbar_side != ToolbarSide::Hidden {
                let side_panel = if self.toolbar_side == ToolbarSide::Right {
                    egui::SidePanel::right("emu_tools")
                } else {
                    egui::SidePanel::left("emu_tools")
                };
                side_panel
                    .exact_width(42.0)
                    .resizable(false)
                    .frame(
                        egui::Frame::new()
                            .fill(p.rail)
                            .stroke(Stroke::new(1.0, p.border))
                            .inner_margin(egui::Margin::symmetric(5, 8)),
                    )
                    .show(vctx, |ui| {
                        ui.vertical_centered(|ui| {
                            if icon_ghost_btn(ui, p, Icon::Fullscreen, self.fullscreen, "Fullscreen (F11)").clicked() {
                                self.fullscreen = !self.fullscreen;
                                vctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
                            }
                            if icon_ghost_btn(ui, p, Icon::Keyboard, self.keymap_mode, "Keymapping Editor").clicked() {
                                self.keymap_mode = !self.keymap_mode;
                            }
                            if icon_ghost_btn(ui, p, Icon::Gamepad, self.overlay_opacity > 0.05, "Toggle Gamepad Overlay").clicked() {
                                self.overlay_opacity = if self.overlay_opacity > 0.05 { 0.0 } else { 0.75 };
                            }
                            if icon_ghost_btn(ui, p, Icon::Rotate, false, "Rotate Display").clicked() {
                                std::mem::swap(&mut self.width, &mut self.height);
                                actions.push(EmulatorAction::ApiPost(
                                    format!("/api/v1/instances/{}/config", self.instance_id),
                                    Some(json!({ "width": self.width, "height": self.height })),
                                    "Display rotated (restart to apply)".into(),
                                ));
                            }
                            if icon_ghost_btn(ui, p, Icon::Camera, false, "Save screenshot (F9)").clicked() {
                                actions.push(EmulatorAction::SaveScreenshot(self.instance_id.clone(), self.title.clone()));
                            }
                            if icon_ghost_btn(ui, p, Icon::Apk, false, "Install APK").clicked() {
                                actions.push(EmulatorAction::OpenApksTab);
                            }
                            if icon_ghost_btn(ui, p, Icon::Volume, self.muted, "Mute / Unmute").clicked() {
                                self.muted = !self.muted;
                                actions.push(EmulatorAction::ApiPost(
                                    format!("/api/v1/instances/{}/config", self.instance_id),
                                    Some(json!({ "audio_enabled": !self.muted })),
                                    if self.muted { "Audio muted".into() } else { "Audio enabled".into() },
                                ));
                            }
                            if icon_ghost_btn(ui, p, Icon::Folder, false, "Open shared folder").clicked() {
                                actions.push(EmulatorAction::OpenSharedFolder(self.instance_id.clone()));
                            }
                            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                                if icon_ghost_btn(ui, p, Icon::More, self.show_more_tools, "More tools").clicked() {
                                    self.show_more_tools = !self.show_more_tools;
                                }
                                ui.add_space(4.0);
                                if icon_ghost_btn(ui, p, Icon::Recents, false, "Android Recents").clicked() {
                                    actions.push(self.key_action(187, "Recents"));
                                }
                                if icon_ghost_btn(ui, p, Icon::Home, false, "Android Home (Ctrl+H)").clicked() {
                                    actions.push(self.key_action(3, "Home"));
                                }
                                if icon_ghost_btn(ui, p, Icon::Back, false, "Android Back").clicked() {
                                    actions.push(self.key_action(4, "Back"));
                                }
                            });
                        });
                    });
            }

            // 3. Dominant Hardware-Rendered Android Display Canvas (~95% of window!)
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(Color32::BLACK).inner_margin(0))
                .show(vctx, |ui| {
                    let avail = ui.available_size();
                    let (rect, resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());
                    let painter = ui.painter_at(rect);

                    if let Some(tex) = &self.tex {
                        let sz = tex.size_vec2();
                        let draw_rect = compute_display_rect(rect, sz, self.scale_mode);
                        painter.image(
                            tex.id(),
                            draw_rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );

                        // Real-time low-latency touch Down/Move/Up + Keyboard/WASD/XInput ONLY while focused, open, & not halted (P1-05)
                        if is_focused && !closing && !emergency_triggered && !self.keymap_mode && !self.show_more_tools {
                            let gw = self.width.max(1) as f32;
                            let gh = self.height.max(1) as f32;
                            let to_guest = |pos: Pos2| -> Option<(i32, i32)> {
                                if !draw_rect.contains(pos) {
                                    return None;
                                }
                                let nx = (pos.x - draw_rect.left()) / draw_rect.width();
                                let ny = (pos.y - draw_rect.top()) / draw_rect.height();
                                Some((
                                    (nx * gw).clamp(0.0, gw - 1.0) as i32,
                                    (ny * gh).clamp(0.0, gh - 1.0) as i32,
                                ))
                            };

                            if resp.drag_started() {
                                if let Some((x, y)) = resp.interact_pointer_pos().and_then(to_guest) {
                                    self.drag_start = Some((x, y, Instant::now()));
                                    actions.push(self.single_touch_action(x, y, "down", "TouchDown"));
                                }
                            } else if resp.dragged() {
                                if let Some((x, y)) = resp.interact_pointer_pos().and_then(to_guest) {
                                    if self.drag_start.as_ref().is_some_and(|(_, _, t)| t.elapsed().as_millis() >= 16) {
                                        self.drag_start = Some((x, y, Instant::now()));
                                        actions.push(self.single_touch_action(x, y, "move", "TouchMove"));
                                    }
                                }
                            } else if resp.drag_stopped() {
                                if let Some((lx, ly, t0)) = self.drag_start.take() {
                                    let (x, y) = resp
                                        .interact_pointer_pos()
                                        .and_then(to_guest)
                                        .unwrap_or((lx, ly));
                                    if self.macro_recorder.is_recording() {
                                        let dur = t0.elapsed().as_millis().clamp(60, 2000) as u32;
                                        self.macro_recorder.record_swipe(
                                            lx as f32 / gw,
                                            ly as f32 / gh,
                                            x as f32 / gw,
                                            y as f32 / gh,
                                            dur,
                                        );
                                    }
                                    actions.push(self.single_touch_action(x, y, "up", "TouchUp"));
                                }
                            } else if resp.clicked() {
                                if let Some((x, y)) = resp.interact_pointer_pos().and_then(to_guest) {
                                    if self.macro_recorder.is_recording() {
                                        self.macro_recorder.record_tap(x as f32 / gw, y as f32 / gh);
                                    }
                                    if self.sync_all && !self.sync_followers.is_empty() {
                                        actions.push(EmulatorAction::ApiPost(
                                            "/api/v1/instances/sync/batch".into(),
                                            Some(json!({
                                                "leader_id": self.instance_id,
                                                "follower_ids": self.sync_followers,
                                                "command": {
                                                    "kind": "touch_batch",
                                                    "points": [
                                                        { "pointer_id": 0, "x": x, "y": y, "pressure": 1024, "phase": "down" },
                                                        { "pointer_id": 0, "x": x, "y": y, "pressure": 0, "phase": "up" }
                                                    ]
                                                }
                                            })),
                                            "Synced Tap".into(),
                                        ));
                                    } else {
                                        let ep = format!("/api/v1/instances/{}/touch", self.instance_id);
                                        actions.push(EmulatorAction::ApiPost(
                                            ep,
                                            Some(json!({ "pointer_id": 0, "x": x, "y": y, "action": "tap" })),
                                            "Tap".into(),
                                        ));
                                    }
                                }
                            }

                            // Live 10-kind KeymapEngine translation: dispatch EVERY command in order (P1-06)!
                            let mut km_cmds: Vec<InputCommand> = Vec::new();
                            if self.keymap_active {
                                let key_table: &[(egui::Key, &str)] = &[
                                    (egui::Key::W, "W"),
                                    (egui::Key::A, "A"),
                                    (egui::Key::S, "S"),
                                    (egui::Key::D, "D"),
                                    (egui::Key::Space, "Space"),
                                    (egui::Key::E, "E"),
                                    (egui::Key::F, "F"),
                                    (egui::Key::Q, "Q"),
                                    (egui::Key::R, "R"),
                                    (egui::Key::C, "C"),
                                    (egui::Key::Tab, "Tab"),
                                    (egui::Key::Num1, "1"),
                                    (egui::Key::Num2, "2"),
                                    (egui::Key::Num3, "3"),
                                    (egui::Key::Num4, "4"),
                                ];
                                let (w_cur, h_cur) = (self.width, self.height);
                                vctx.input(|i| {
                                    if i.key_pressed(egui::Key::F1) {
                                        self.aim_locked = !self.aim_locked;
                                        if !self.aim_locked {
                                            if let Some(cmd) =
                                                self.keymap_engine.stop_mouse_look(w_cur, h_cur)
                                            {
                                                km_cmds.push(cmd);
                                            }
                                        }
                                    }
                                    for &(ek, label) in key_table {
                                        if i.key_pressed(ek) {
                                            km_cmds.extend(
                                                self.keymap_engine.on_key(label, true, w_cur, h_cur),
                                            );
                                        }
                                        if i.key_released(ek) {
                                            km_cmds.extend(
                                                self.keymap_engine.on_key(label, false, w_cur, h_cur),
                                            );
                                        }
                                    }
                                    if self.aim_locked {
                                        let delta = i.pointer.delta();
                                        if delta.x.abs() > 0.1 || delta.y.abs() > 0.1 {
                                            if let Some(cmd) = self.keymap_engine.on_mouse_look(
                                                delta.x * self.mouse_sensitivity,
                                                delta.y * self.mouse_sensitivity,
                                                w_cur,
                                                h_cur,
                                            ) {
                                                km_cmds.push(cmd);
                                            }
                                        }
                                    }
                                });
                                // Pulse active Turbo/RepeatTap bindings every frame so Repeat controls fire rapid taps
                                if let Some(turbo_cmd) = self.keymap_engine.pulse_turbo(w_cur, h_cur) {
                                    km_cmds.push(turbo_cmd);
                                }
                                for cmd in km_cmds {
                                    if self.sync_all && !self.sync_followers.is_empty() {
                                        if let Ok(cmd_val) = serde_json::to_value(&cmd) {
                                            actions.push(EmulatorAction::ApiPost(
                                                "/api/v1/instances/sync/batch".into(),
                                                Some(json!({
                                                    "leader_id": self.instance_id,
                                                    "follower_ids": self.sync_followers,
                                                    "command": cmd_val,
                                                })),
                                                String::new(),
                                            ));
                                        }
                                    } else if let Some((ep, payload)) =
                                        input_command_to_api(&self.instance_id, cmd)
                                    {
                                        actions.push(EmulatorAction::ApiPost(
                                            ep,
                                            Some(payload),
                                            String::new(),
                                        ));
                                    }
                                }
                            }

                            // Native XInput controller polling with overflow-safe i32 diffs & full stick/trigger tracking (P1-07)
                            if let Some(gp) = self.xinput.poll() {
                                let mut mask: u16 = 0;
                                if gp.pressed_buttons.contains("Pad A") {
                                    mask |= 0x1000;
                                }
                                if gp.pressed_buttons.contains("Pad B") {
                                    mask |= 0x2000;
                                }
                                if gp.pressed_buttons.contains("Pad X") {
                                    mask |= 0x4000;
                                }
                                if gp.pressed_buttons.contains("Pad Y") {
                                    mask |= 0x8000;
                                }
                                // Apply user deadzone BEFORE sending so sticks inside deadzone send exact (0, 0)
                                // and always cross both user deadzone and daemon 0.15 activation threshold cleanly.
                                let dz = self.gamepad_deadzone.clamp(0.05, 0.35);
                                let l_mag = gp.left_stick.0.hypot(gp.left_stick.1);
                                let (lx, ly) = if l_mag <= dz {
                                    (0i16, 0i16)
                                } else {
                                    (
                                        (gp.left_stick.0 * 32767.0).round().clamp(-32767.0, 32767.0) as i16,
                                        (-gp.left_stick.1 * 32767.0).round().clamp(-32767.0, 32767.0) as i16,
                                    )
                                };
                                let r_mag = gp.right_stick.0.hypot(gp.right_stick.1);
                                let (rx, ry) = if r_mag <= dz {
                                    (0i16, 0i16)
                                } else {
                                    (
                                        (gp.right_stick.0 * 32767.0).round().clamp(-32767.0, 32767.0) as i16,
                                        (-gp.right_stick.1 * 32767.0).round().clamp(-32767.0, 32767.0) as i16,
                                    )
                                };
                                let lt = (gp.left_trigger * 255.0).round().clamp(0.0, 255.0) as u8;
                                let rt = (gp.right_trigger * 255.0).round().clamp(0.0, 255.0) as u8;
                                let prev_l_active = ((self.last_xinput_axes.0 as f32) / 32767.0)
                                    .hypot((self.last_xinput_axes.1 as f32) / 32767.0)
                                    > 0.15;
                                let cur_l_active = ((lx as f32) / 32767.0)
                                    .hypot((ly as f32) / 32767.0)
                                    > 0.15;
                                let prev_r_active = ((self.last_xinput_axes.2 as f32) / 32767.0)
                                    .hypot((self.last_xinput_axes.3 as f32) / 32767.0)
                                    > 0.15;
                                let cur_r_active = ((rx as f32) / 32767.0)
                                    .hypot((ry as f32) / 32767.0)
                                    > 0.15;
                                let lt_crossed = (lt >= 40) != (self.last_xinput_triggers.0 >= 40)
                                    || (lt == 0 && self.last_xinput_triggers.0 != 0);
                                let rt_crossed = (rt >= 40) != (self.last_xinput_triggers.1 >= 40)
                                    || (rt == 0 && self.last_xinput_triggers.1 != 0);
                                let axes_moved =
                                    prev_l_active != cur_l_active
                                        || prev_r_active != cur_r_active
                                        || lt_crossed
                                        || rt_crossed
                                        || ((lx as i32) - (self.last_xinput_axes.0 as i32)).abs() > 1500
                                        || ((ly as i32) - (self.last_xinput_axes.1 as i32)).abs() > 1500
                                        || ((rx as i32) - (self.last_xinput_axes.2 as i32)).abs() > 1500
                                        || ((ry as i32) - (self.last_xinput_axes.3 as i32)).abs() > 1500
                                        || lt.abs_diff(self.last_xinput_triggers.0) > 15
                                        || rt.abs_diff(self.last_xinput_triggers.1) > 15;
                                if mask != self.last_xinput_buttons || axes_moved {
                                    self.last_xinput_buttons = mask;
                                    self.last_xinput_axes = (lx, ly, rx, ry);
                                    self.last_xinput_triggers = (lt, rt);
                                    self.xinput_seq = self.xinput_seq.wrapping_add(1);
                                    actions.push(EmulatorAction::ApiPost(
                                        format!("/api/v1/instances/{}/gamepad", self.instance_id),
                                        Some(json!({
                                            "sequence": self.xinput_seq,
                                            "controller_id": 0,
                                            "buttons": mask,
                                            "lx": lx,
                                            "ly": ly,
                                            "rx": rx,
                                            "ry": ry,
                                            "lt": lt,
                                            "rt": rt,
                                            "client_ts_ms": 0,
                                        })),
                                        String::new(),
                                    ));
                                }
                            }

                            // Direct physical navigation keys (Enter, Backspace, Arrows)
                            let nav_key = vctx.input(|i| {
                                [
                                    (egui::Key::Enter, "Enter"),
                                    (egui::Key::Backspace, "Backspace"),
                                    (egui::Key::ArrowUp, "ArrowUp"),
                                    (egui::Key::ArrowDown, "ArrowDown"),
                                    (egui::Key::ArrowLeft, "ArrowLeft"),
                                    (egui::Key::ArrowRight, "ArrowRight"),
                                ]
                                .into_iter()
                                .find(|(k, _)| i.key_pressed(*k))
                                .map(|(_, w)| w)
                            });
                            if let Some(w3c) = nav_key {
                                actions.push(EmulatorAction::ApiPost(
                                    format!("/api/v1/instances/{}/key", self.instance_id),
                                    Some(json!({ "key": w3c, "event_type": "keypress" })),
                                    format!("Key {w3c}"),
                                ));
                            }
                        }

                        // Translucent Active Keymap Hints (when overlay opacity > 0) OR Full 10-Kind Drag-and-Drop Editor
                        if self.keymap_mode || (self.keymap_active && self.overlay_opacity > 0.05) {
                            let alpha = if self.keymap_mode {
                                120
                            } else {
                                (self.overlay_opacity * 95.0) as u8
                            };
                            let mut remove_idx = None;
                            let mut changed = false;
                            let controls = &mut self.keymap_layout.controls;
                            for (idx, ctrl) in controls.iter_mut().enumerate() {
                                let center = Pos2::new(
                                    draw_rect.left() + ctrl.x * draw_rect.width(),
                                    draw_rect.top() + ctrl.y * draw_rect.height(),
                                );
                                let radius = match ctrl.kind {
                                    ControlKind::Joystick | ControlKind::Tilt => 38.0,
                                    ControlKind::Skill | ControlKind::Aim => 24.0,
                                    _ => 18.0,
                                };
                                let label = match ctrl.kind {
                                    ControlKind::Joystick => ctrl.keys.join(""),
                                    ControlKind::Aim => format!("Aim({})", ctrl.key),
                                    ControlKind::Skill => format!("S:{}", ctrl.key),
                                    ControlKind::Swipe => format!("Sw:{}", ctrl.key),
                                    _ => ctrl.key.clone(),
                                };
                                painter.circle(
                                    center,
                                    radius,
                                    Color32::from_rgba_unmultiplied(
                                        p.accent.r(),
                                        p.accent.g(),
                                        p.accent.b(),
                                        alpha,
                                    ),
                                    Stroke::new(if self.keymap_mode { 2.0 } else { 1.2 }, p.accent),
                                );
                                painter.text(
                                    center,
                                    egui::Align2::CENTER_CENTER,
                                    &label,
                                    egui::FontId::proportional(11.5),
                                    Color32::WHITE,
                                );
                                if self.keymap_mode {
                                    let pr =
                                        Rect::from_center_size(center, Vec2::splat(radius * 2.0));
                                    let pin_resp = ui.interact(
                                        pr,
                                        egui::Id::new(("ekp", idx)),
                                        Sense::click_and_drag(),
                                    );
                                    if pin_resp.clicked() {
                                        self.selected_pin = Some(idx);
                                    }
                                    if pin_resp.dragged() {
                                        self.selected_pin = Some(idx);
                                        if let Some(ptr) = ui.ctx().pointer_interact_pos() {
                                            ctrl.x = ((ptr.x - draw_rect.left()) / draw_rect.width())
                                                .clamp(0.04, 0.96);
                                            ctrl.y = ((ptr.y - draw_rect.top()) / draw_rect.height())
                                                .clamp(0.04, 0.96);
                                            changed = true;
                                        }
                                    }
                                    if pin_resp.secondary_clicked() {
                                        remove_idx = Some(idx);
                                        if self.selected_pin == Some(idx) {
                                            self.selected_pin = None;
                                        }
                                    }
                                }
                            }
                            if let Some(i) = remove_idx {
                                controls.remove(i);
                                changed = true;
                            }
                            if changed {
                                self.keymap_engine
                                    .load_controls(self.keymap_layout.controls.clone());
                            }
                        }
                    } else {
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "Connecting to Android display stream…",
                            egui::FontId::proportional(14.0),
                            p.muted,
                        );
                    }
                });

            // 5. Complete Consumer Keymapping & Gamepad Floating Editor Bar
            if self.keymap_mode {
                egui::Area::new(egui::Id::new(("km_bar", &self.instance_id)))
                    .anchor(egui::Align2::CENTER_TOP, [0.0, 44.0])
                    .show(vctx, |ui| {
                        egui::Frame::new()
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0, p.border_strong))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("Keymap").strong());
                                        if secondary_btn(ui, p, None, "+ Tap").clicked() {
                                            self.keymap_layout.controls.push(Control::tap(0.5, 0.5, "F"));
                                            self.keymap_engine.load_controls(self.keymap_layout.controls.clone());
                                        }
                                        if secondary_btn(ui, p, None, "+ Repeat").clicked() {
                                            let mut c = Control::tap(0.68, 0.62, "R");
                                            c.kind = ControlKind::Turbo;
                                            c.speed = 6.0;
                                            self.keymap_layout.controls.push(c);
                                            self.keymap_engine.load_controls(self.keymap_layout.controls.clone());
                                        }
                                        if secondary_btn(ui, p, None, "+ Swipe").clicked() {
                                            self.keymap_layout.controls.push(Control::swipe(0.5, 0.65, 0.5, 0.35, "Space"));
                                            self.keymap_engine.load_controls(self.keymap_layout.controls.clone());
                                        }
                                        if secondary_btn(ui, p, None, "+ WASD").clicked() {
                                            self.keymap_layout.controls.push(Control::joystick(0.18, 0.72, 0.12));
                                            self.keymap_engine.load_controls(self.keymap_layout.controls.clone());
                                        }
                                        if secondary_btn(ui, p, None, "+ Aim").clicked() {
                                            self.keymap_layout.controls.push(Control::aim(0.58, 0.42, "F1", self.mouse_sensitivity));
                                            self.keymap_engine.load_controls(self.keymap_layout.controls.clone());
                                        }
                                        if secondary_btn(ui, p, None, "+ Skill").clicked() {
                                            self.keymap_layout.controls.push(Control::skill(0.82, 0.62, "Q", 0.10));
                                            self.keymap_engine.load_controls(self.keymap_layout.controls.clone());
                                        }
                                        ui.separator();
                                        if secondary_btn(ui, p, None, "Shooter").clicked() {
                                            let mut l = KeymapLayout::from_template(GenreTemplate::Shooter);
                                            l.name = format!("{} Shooter", self.title);
                                            self.keymap_engine.load_controls(l.controls.clone());
                                            self.keymap_layout = l;
                                            self.selected_pin = None;
                                        }
                                        if secondary_btn(ui, p, None, "MOBA").clicked() {
                                            let mut l = KeymapLayout::from_template(GenreTemplate::Moba);
                                            l.name = format!("{} MOBA", self.title);
                                            self.keymap_engine.load_controls(l.controls.clone());
                                            self.keymap_layout = l;
                                            self.selected_pin = None;
                                        }
                                        if secondary_btn(ui, p, None, "Racing").clicked() {
                                            let mut l = KeymapLayout::from_template(GenreTemplate::RacingTilt);
                                            l.name = format!("{} Racing", self.title);
                                            self.keymap_engine.load_controls(l.controls.clone());
                                            self.keymap_layout = l;
                                            self.selected_pin = None;
                                        }
                                        ui.separator();
                                        if accent_btn(ui, p, None, "Save").clicked() {
                                            let legacy = self.keymap_layout.to_legacy_profile();
                                            actions.push(EmulatorAction::ApiPost(
                                                "/api/v1/keymaps".into(),
                                                Some(serde_json::to_value(legacy).unwrap_or_else(|_| json!({}))),
                                                "Keymap saved".into(),
                                            ));
                                            self.keymap_mode = false;
                                        }
                                        if secondary_btn(ui, p, None, "Done").clicked() {
                                            self.keymap_mode = false;
                                        }
                                    });
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        let km_lbl = if self.keymap_active { "Enabled (Ctrl+K)" } else { "Paused (Ctrl+K)" };
                                        if secondary_btn(ui, p, None, km_lbl).clicked() {
                                            self.keymap_active = !self.keymap_active;
                                        }
                                        ui.label(RichText::new("Overlay").size(11.5).color(p.muted));
                                        fluent_slider_f32(ui, p, ("km_ov", &self.instance_id), &mut self.overlay_opacity, 0.0..=1.0, 74.0);
                                        ui.label(RichText::new("Sens").size(11.5).color(p.muted));
                                        fluent_slider_f32(ui, p, ("km_sens", &self.instance_id), &mut self.mouse_sensitivity, 0.3..=2.5, 74.0);
                                        ui.label(RichText::new("Deadzone").size(11.5).color(p.muted));
                                        fluent_slider_f32(ui, p, ("km_dz", &self.instance_id), &mut self.gamepad_deadzone, 0.05..=0.35, 74.0);
                                        if secondary_btn(ui, p, None, "Export JSON").clicked() {
                                            if let Ok(txt) = serde_json::to_string_pretty(&self.keymap_layout) {
                                                vctx.copy_text(txt);
                                                self.keymap_status = "Copied keymap JSON to clipboard".into();
                                            }
                                        }
                                        if let Some(idx) = self.selected_pin {
                                            if let Some(ctrl) = self.keymap_layout.controls.get_mut(idx) {
                                                ui.separator();
                                                ui.label(RichText::new("Key:").size(11.5).color(p.muted));
                                                let resp = ui.add(
                                                    egui::TextEdit::singleline(&mut ctrl.key)
                                                        .desired_width(48.0),
                                                );
                                                if resp.changed() {
                                                    self.keymap_engine.load_controls(self.keymap_layout.controls.clone());
                                                }
                                            }
                                        }
                                        if !self.keymap_status.is_empty() {
                                            ui.label(RichText::new(&self.keymap_status).size(11.0).color(p.accent));
                                        }
                                    });
                                });
                            });
                    });
            }

            // Live Macro Recording Banner (when recording)
            if self.macro_recorder.is_recording() {
                egui::Area::new(egui::Id::new(("mac_rec_bar", &self.instance_id)))
                    .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -14.0])
                    .show(vctx, |ui| {
                        egui::Frame::new()
                            .fill(Color32::from_rgb(127, 29, 29))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let count = self.macro_recorder.recorded_count();
                                    ui.label(
                                        RichText::new(format!("REC · {count} step(s)"))
                                            .strong()
                                            .color(Color32::WHITE),
                                    );
                                    if secondary_btn(ui, p, None, "Stop & Save").clicked() {
                                        let ts = std::time::SystemTime::now()
                                            .duration_since(std::time::UNIX_EPOCH)
                                            .map(|d| d.as_secs() % 10_000)
                                            .unwrap_or(0);
                                        let vmac = self.macro_recorder.finish(format!("{} Macro {ts}", self.title));
                                        let name = vmac.name.clone();
                                        actions.push(EmulatorAction::ApiPost(
                                            "/api/v1/visual-macros".into(),
                                            Some(serde_json::to_value(vmac).unwrap_or_else(|_| json!({}))),
                                            format!("Saved recorded macro '{name}'"),
                                        ));
                                    }
                                });
                            });
                    });
            }

            // 6. Clean Two-Column More Tools Flyout (`media_1798391184934_0d331413.png`)
            if self.show_more_tools {
                egui::Area::new(egui::Id::new(("more_tools_flyout", &self.instance_id)))
                    .anchor(egui::Align2::RIGHT_BOTTOM, [-52.0, -44.0])
                    .show(vctx, |ui| {
                        egui::Frame::new()
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0, p.border_strong))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.horizontal_top(|ui| {
                                    // Left column
                                    ui.vertical(|ui| {
                                        ui.set_width(196.0);
                                        if flyout_item(ui, p, Icon::Keyboard, "Keyboard and gamepad", None) {
                                            self.keymap_mode = true;
                                            self.show_more_tools = false;
                                        }
                                        let rec_lbl = if self.macro_recorder.is_recording() {
                                            "Stop recording macro"
                                        } else {
                                            "Record live macro"
                                        };
                                        if flyout_item(ui, p, Icon::Macro, rec_lbl, None) {
                                            if self.macro_recorder.is_recording() {
                                                let ts = std::time::SystemTime::now()
                                                    .duration_since(std::time::UNIX_EPOCH)
                                                    .map(|d| d.as_secs() % 10_000)
                                                    .unwrap_or(0);
                                                let vmac = self.macro_recorder.finish(
                                                    format!("{} Macro {ts}", self.title),
                                                );
                                                let name = vmac.name.clone();
                                                actions.push(EmulatorAction::ApiPost(
                                                    "/api/v1/visual-macros".into(),
                                                    Some(serde_json::to_value(vmac).unwrap_or_else(|_| json!({}))),
                                                    format!("Saved recorded macro '{name}'"),
                                                ));
                                            } else {
                                                self.macro_recorder.start();
                                            }
                                            self.show_more_tools = false;
                                        }
                                        if flyout_item(ui, p, Icon::Macro, "Macros & Agent manager", None) {
                                            actions.push(EmulatorAction::OpenMacrosTab);
                                            self.show_more_tools = false;
                                        }
                                        if flyout_item(ui, p, Icon::Sync, if self.sync_all { "Synchronizer (On)" } else { "Synchronizer" }, None) {
                                            self.sync_all = !self.sync_all;
                                        }
                                        if flyout_item(ui, p, Icon::Remote, "Remote control", None) {
                                            actions.push(EmulatorAction::OpenRemoteTab);
                                            self.show_more_tools = false;
                                        }
                                        ui.separator();
                                        if flyout_item(ui, p, Icon::Settings, "Device settings", None) {
                                            actions.push(EmulatorAction::OpenSettings(self.instance_id.clone()));
                                            self.show_more_tools = false;
                                        }
                                        if flyout_item(ui, p, Icon::Restart, "Restart device", None) {
                                            actions.push(EmulatorAction::ApiPost(
                                                format!("/api/v1/instances/{}/restart", self.instance_id),
                                                None,
                                                format!("Restarting {}…", self.title),
                                            ));
                                            self.show_more_tools = false;
                                        }
                                    });
                                    ui.separator();
                                    // Right column
                                    ui.vertical(|ui| {
                                        ui.set_width(196.0);
                                        if flyout_item(ui, p, Icon::Camera, "Screenshot", Some("F9")) {
                                            actions.push(EmulatorAction::SaveScreenshot(self.instance_id.clone(), self.title.clone()));
                                            self.show_more_tools = false;
                                        }
                                        if flyout_item(ui, p, Icon::Apk, "Install APK", None) {
                                            actions.push(EmulatorAction::OpenApksTab);
                                            self.show_more_tools = false;
                                        }
                                        if flyout_item(ui, p, Icon::Volume, if self.muted { "Unmute volume" } else { "Mute volume" }, None) {
                                            self.muted = !self.muted;
                                        }
                                        if flyout_item(ui, p, Icon::Shake, "Shake device", None) {
                                            actions.push(EmulatorAction::ApiPost(
                                                format!("/api/v1/instances/{}/shake", self.instance_id),
                                                None,
                                                "Shake event sent".into(),
                                            ));
                                            self.show_more_tools = false;
                                        }
                                        if flyout_item(ui, p, Icon::Folder, "Shared folder", None) {
                                            actions.push(EmulatorAction::OpenSharedFolder(self.instance_id.clone()));
                                            self.show_more_tools = false;
                                        }
                                    });
                                });
                            });
                    });
            }

            vctx.request_repaint_after(Duration::from_millis(16));
        });

        actions
    }

    fn single_touch_action(&self, x: i32, y: i32, phase: &str, label: &str) -> EmulatorAction {
        if self.sync_all && !self.sync_followers.is_empty() {
            let pressure = if phase == "up" { 0 } else { 1024 };
            EmulatorAction::ApiPost(
                "/api/v1/instances/sync/batch".into(),
                Some(json!({
                    "leader_id": self.instance_id,
                    "follower_ids": self.sync_followers,
                    "command": {
                        "kind": "touch_batch",
                        "points": [{
                            "pointer_id": 0,
                            "x": x,
                            "y": y,
                            "pressure": pressure,
                            "phase": phase,
                        }]
                    }
                })),
                label.into(),
            )
        } else {
            EmulatorAction::ApiPost(
                format!("/api/v1/instances/{}/touch", self.instance_id),
                Some(json!({ "pointer_id": 0, "x": x, "y": y, "action": phase })),
                label.into(),
            )
        }
    }

    fn key_action(&self, keycode: u32, label: &str) -> EmulatorAction {
        if self.sync_all && !self.sync_followers.is_empty() {
            let mut ids = Vec::with_capacity(1 + self.sync_followers.len());
            ids.push(self.instance_id.clone());
            ids.extend(self.sync_followers.iter().cloned());
            EmulatorAction::ApiPost(
                "/api/v1/instances/sync/key".into(),
                Some(json!({ "ids": ids, "keycode": keycode })),
                label.into(),
            )
        } else {
            EmulatorAction::ApiPost(
                format!("/api/v1/instances/{}/key", self.instance_id),
                Some(json!({ "keycode": keycode })),
                label.into(),
            )
        }
    }
}

fn input_command_to_api(instance_id: &str, cmd: InputCommand) -> Option<(String, Value)> {
    match cmd {
        InputCommand::TouchBatch { points } => {
            let touches: Vec<Value> = points
                .into_iter()
                .map(|p| {
                    let act = match p.phase {
                        TouchPhase::Down => "down",
                        TouchPhase::Move => "move",
                        TouchPhase::Up => "up",
                    };
                    json!({
                        "pointer_id": p.pointer_id,
                        "x": p.x,
                        "y": p.y,
                        "action": act,
                        "pressure": p.pressure,
                    })
                })
                .collect();
            Some((
                format!("/api/v1/instances/{instance_id}/touch"),
                json!({ "touches": touches }),
            ))
        }
        InputCommand::Swipe {
            x1,
            y1,
            x2,
            y2,
            duration_ms,
        } => Some((
            format!("/api/v1/instances/{instance_id}/swipe"),
            json!({ "x1": x1, "y1": y1, "x2": x2, "y2": y2, "duration_ms": duration_ms }),
        )),
        InputCommand::ReleaseAll => Some((
            format!("/api/v1/instances/{instance_id}/release-inputs"),
            json!({}),
        )),
        _ => None,
    }
}

fn flyout_item(
    ui: &mut egui::Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    shortcut: Option<&str>,
) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.surface_hover);
    }
    paint_icon(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 16.0, rect.center().y),
            Vec2::splat(15.0),
        ),
        icon,
        p.text_sec,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 34.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        p.text,
    );
    if let Some(sc) = shortcut {
        ui.painter().text(
            Pos2::new(rect.right() - 10.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            sc,
            egui::FontId::monospace(11.5),
            p.muted,
        );
    }
    resp.clicked()
}

/// Background worker that streams raw uncompressed RGBA8888 frames directly from
/// `/api/v1/instances/{id}/stream.rgba` (backed by `emulator.exe`'s native gRPC
/// `EmulatorController::streamScreenshot` — 60+ FPS, zero FFmpeg, zero encode/decode latency!).
/// Gracefully falls back to H.264 / JPEG if the gRPC stream is unavailable.
fn run_stream_worker(
    client: ApiClient,
    id: String,
    w: u32,
    h: u32,
    buf: Arc<Mutex<LiveStreamBuffer>>,
    stop: Arc<AtomicBool>,
) {
    // Preserve exact aspect ratio when downscaling for UI texture
    let (dec_w, dec_h) = if w >= h && w > 960 {
        (960u32, ((h * 960) / w.max(1)).max(2) & !1)
    } else if h > w && h > 960 {
        (((w * 960) / h.max(1)).max(2) & !1, 960u32)
    } else {
        (w.max(2) & !1, h.max(2) & !1)
    };

    // Immediately fetch 1 fast frame so display appears in <120ms while stream connects
    if let Ok(img) = client.fetch_image(&format!("/api/v1/instances/{id}/screen.jpg?q=78")) {
        let mut g = buf.lock();
        g.latest_frame = Some(img);
        g.stream_mode = "Live".into();
        g.dirty = true;
    }

    // 0. Primary zero-HTTP direct Win32 Named Shared Memory framebuffer (AetherRuntime <1 ms path!)
    #[cfg(windows)]
    {
        if let Ok(info) = client.get_json(&format!("/api/v1/instances/{id}/display-transport")) {
            if let (Some(shm_map), Some(shm_evt)) = (
                info.get("shm_mapping").and_then(|v| v.as_str()),
                info.get("shm_event").and_then(|v| v.as_str()),
            ) {
                let expected_pid = info.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32);
                // Retry briefly while aether-vm-x86_64.exe initializes gfxstream post callback
                let mut reader = None;
                for _ in 0..25 {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Ok(r) = aetherdroid_core::shm_fb::AetherShmReader::open_for_pid(
                        shm_map,
                        shm_evt,
                        expected_pid,
                    ) {
                        reader = Some(r);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
                if let Some(mut shm) = reader {
                    let mut raw = Vec::new();
                    let mut frames = 0u32;
                    let mut fps_t0 = Instant::now();
                    let mut shm_closed = false;
                    while !stop.load(Ordering::Relaxed) {
                        match shm.wait_and_read_outcome(&mut raw, Duration::from_millis(50)) {
                            aetherdroid_core::shm_fb::ShmReadOutcome::Frame(meta) => {
                                frames += 1;
                                let elapsed = fps_t0.elapsed().as_secs_f32();
                                let cur_fps = if elapsed >= 0.8 {
                                    let f = frames as f32 / elapsed;
                                    frames = 0;
                                    fps_t0 = Instant::now();
                                    Some(f)
                                } else {
                                    None
                                };
                                let handoff_ms = if meta.timestamp_us > 0 {
                                    aetherdroid_core::shm_fb::shm_qpc_now_us()
                                        .saturating_sub(meta.timestamp_us)
                                        as f32
                                        / 1000.0
                                } else {
                                    0.0
                                };
                                let img = ColorImage::from_rgba_unmultiplied(
                                    [meta.width as usize, meta.height as usize],
                                    &raw,
                                );
                                let mut g = buf.lock();
                                g.latest_frame = Some(img);
                                g.stream_mode = if handoff_ms > 0.0 && handoff_ms < 250.0 {
                                    format!("SHM · {handoff_ms:.1}ms")
                                } else {
                                    "SHM".into()
                                };
                                if let Some(f) = cur_fps {
                                    g.fps = f;
                                }
                                g.dirty = true;
                            }
                            aetherdroid_core::shm_fb::ShmReadOutcome::NoNewFrame => {}
                            aetherdroid_core::shm_fb::ShmReadOutcome::Closed => {
                                shm_closed = true;
                                break;
                            }
                        }
                    }
                    if !shm_closed {
                        return;
                    }
                    // Producer exited or restarted: fall through cleanly to gRPC/H.264/JPEG fallback.
                    let mut g = buf.lock();
                    g.stream_mode = "Reconnecting".into();
                }
            }
        }
    }

    // 1. Secondary zero-FFmpeg 60+ FPS native gRPC RGBA stream (SDK Compatibility / fallback)
    let rgba_url = format!(
        "{}/api/v1/instances/{id}/stream.rgba?width={dec_w}&height={dec_h}",
        client.base_url()
    );
    let stream_http = reqwest::blocking::Client::builder()
        .timeout(None)
        .connect_timeout(Duration::from_secs(3))
        .build()
        .ok();

    if let Some(ref http) = stream_http {
        while !stop.load(Ordering::Relaxed) {
            let resp = http.get(&rgba_url).bearer_auth(client.token()).send();
            if let Ok(mut r) = resp {
                if r.status().is_success() {
                    let mut hdr = [0u8; 16];
                    let mut raw = Vec::new();
                    let mut frames = 0u32;
                    let mut fps_t0 = Instant::now();
                    let mut got_any = false;
                    while !stop.load(Ordering::Relaxed) {
                        if r.read_exact(&mut hdr).is_err() {
                            break;
                        }
                        let fw = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
                        let fh = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
                        let _seq = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
                        let len = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
                        let expected = (fw as usize).saturating_mul(fh as usize).saturating_mul(4);
                        if fw == 0
                            || fh == 0
                            || len == 0
                            || len != expected
                            || len > 32 * 1024 * 1024
                        {
                            break;
                        }
                        if raw.len() != len {
                            raw.resize(len, 0);
                        }
                        if r.read_exact(&mut raw).is_err() {
                            break;
                        }
                        got_any = true;
                        frames += 1;
                        let elapsed = fps_t0.elapsed().as_secs_f32();
                        let cur_fps = if elapsed >= 0.8 {
                            let f = frames as f32 / elapsed;
                            frames = 0;
                            fps_t0 = Instant::now();
                            Some(f)
                        } else {
                            None
                        };
                        let img =
                            ColorImage::from_rgba_unmultiplied([fw as usize, fh as usize], &raw);
                        let mut g = buf.lock();
                        g.latest_frame = Some(img);
                        g.stream_mode = "gRPC".into();
                        if let Some(f) = cur_fps {
                            g.fps = f;
                        }
                        g.dirty = true;
                    }
                    if got_any {
                        std::thread::sleep(Duration::from_millis(120));
                        continue;
                    }
                }
            }
            // If gRPC stream didn't deliver frames, break out to H.264/JPEG fallback
            break;
        }
    }

    let url = format!(
        "{}/api/v1/instances/{id}/stream.h264?bitrate=6000000",
        client.base_url()
    );
    let auth_header = format!("Authorization: Bearer {}\r\n", client.token());

    // 2. Fallback: low-latency H.264 pipe via ffmpeg
    let ffmpeg = [
        "ffmpeg.exe",
        r"C:\Users\Zhen Li\AppData\Local\Microsoft\WinGet\Links\ffmpeg.exe",
    ]
    .into_iter()
    .find(|p| {
        let mut cmd = Command::new(p);
        cmd.arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.status().is_ok()
    });

    if let Some(ff) = ffmpeg {
        while !stop.load(Ordering::Relaxed) {
            let mut cmd = Command::new(ff);
            cmd.args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-probesize",
                "32768",
                "-analyzeduration",
                "0",
                "-headers",
                &auth_header,
                "-f",
                "h264",
                "-i",
                &url,
                "-vf",
                &format!("scale={dec_w}:{dec_h}"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            let child = cmd.spawn();

            if let Ok(mut proc_h) = child {
                if let Some(mut stdout) = proc_h.stdout.take() {
                    let frame_bytes = (dec_w * dec_h * 4) as usize;
                    let mut raw = vec![0u8; frame_bytes];
                    let mut frames = 0u32;
                    let mut fps_t0 = Instant::now();
                    let mut got_any = false;
                    while !stop.load(Ordering::Relaxed) {
                        if stdout.read_exact(&mut raw).is_err() {
                            break;
                        }
                        got_any = true;
                        frames += 1;
                        let elapsed = fps_t0.elapsed().as_secs_f32();
                        let cur_fps = if elapsed >= 0.8 {
                            let f = frames as f32 / elapsed;
                            frames = 0;
                            fps_t0 = Instant::now();
                            Some(f)
                        } else {
                            None
                        };
                        let img = ColorImage::from_rgba_unmultiplied(
                            [dec_w as usize, dec_h as usize],
                            &raw,
                        );
                        let mut g = buf.lock();
                        g.latest_frame = Some(img);
                        g.stream_mode = "H.264".into();
                        if let Some(f) = cur_fps {
                            g.fps = f;
                        }
                        g.dirty = true;
                    }
                    let _ = proc_h.kill();
                    let _ = proc_h.wait();
                    if got_any {
                        continue;
                    }
                }
            }
            // Fallback to fast JPEG preview if H.264 stream not ready yet
            if let Ok(img) = client.fetch_image(&format!("/api/v1/instances/{id}/screen.jpg?q=72"))
            {
                let mut g = buf.lock();
                g.latest_frame = Some(img);
                g.stream_mode = "JPEG".into();
                g.fps = 8.0;
                g.dirty = true;
            }
            std::thread::sleep(Duration::from_millis(180));
        }
    } else {
        while !stop.load(Ordering::Relaxed) {
            if let Ok(img) = client.fetch_image(&format!("/api/v1/instances/{id}/screen.jpg?q=72"))
            {
                let mut g = buf.lock();
                g.latest_frame = Some(img);
                g.stream_mode = "JPEG".into();
                g.dirty = true;
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_mode_never_crops_on_ultrawide_or_tall_viewports() {
        // 19.3:9 phone viewport displaying 16:9 game (1280x720)
        let ultrawide = Rect::from_min_size(Pos2::ZERO, Vec2::new(1930.0, 900.0));
        let fit = compute_display_rect(ultrawide, Vec2::new(1280.0, 720.0), ScaleMode::Fit);
        assert!(fit.top() >= ultrawide.top() - 0.01);
        assert!(fit.bottom() <= ultrawide.bottom() + 0.01);
        assert!(fit.left() >= ultrawide.left() - 0.01);
        assert!(fit.right() <= ultrawide.right() + 0.01);
        assert!((fit.width() / fit.height() - (16.0 / 9.0)).abs() < 0.01);

        // Tall portrait viewport displaying 16:9 game
        let tall = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 1000.0));
        let fit_tall = compute_display_rect(tall, Vec2::new(1280.0, 720.0), ScaleMode::Fit);
        assert!(fit_tall.width() <= tall.width() + 0.01);
        assert!(fit_tall.height() <= tall.height() + 0.01);
    }

    #[test]
    fn fill_and_integer_modes_behave_accurately() {
        let avail = Rect::from_min_size(Pos2::ZERO, Vec2::new(2000.0, 1100.0));
        let tex = Vec2::new(640.0, 360.0);
        let int_r = compute_display_rect(avail, tex, ScaleMode::Integer);
        assert!((int_r.width() - 1920.0).abs() < 0.01);
        assert!((int_r.height() - 1080.0).abs() < 0.01);

        let fill_r = compute_display_rect(avail, tex, ScaleMode::Fill);
        assert!(fill_r.width() >= avail.width() - 0.01);
        assert!(fill_r.height() >= avail.height() - 0.01);
    }
}
