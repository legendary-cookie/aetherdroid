//! Permitted AFK automation engine: structured macros (loops, delays, conditionals),
//! pure-Rust template-matching image recognition, optional OCR hook, scheduler,
//! webhooks, and sandboxed plugin manifest validation.

use image::GrayImage;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum AutomationError {
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
    #[error("plugin permission denied: {0}")]
    PermissionDenied(String),
    #[error("macro validation failed: {0}")]
    InvalidMacro(String),
}

pub type Result<T> = std::result::Result<T, AutomationError>;

/// Structured macro step supporting delays, loops, conditionals, app control, and webhooks.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum MacroStep {
    Tap {
        x: i32,
        y: i32,
    },
    Swipe {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    },
    Key {
        keycode: u32,
    },
    WaitMs {
        ms: u64,
    },
    Loop {
        iterations: u32,
        body: Vec<MacroStep>,
    },
    WaitForImage {
        template_path: String,
        threshold: f32,
        timeout_ms: u64,
    },
    LaunchApp {
        package_name: String,
    },
    RestartApp {
        package_name: String,
    },
    NotifyWebhook {
        url: String,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroScript {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub steps: Vec<MacroStep>,
}

impl MacroScript {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            return Err(AutomationError::InvalidMacro("macro name is empty".into()));
        }
        validate_steps(&self.steps, 0)
    }
}

fn validate_steps(steps: &[MacroStep], depth: usize) -> Result<()> {
    if depth > 8 {
        return Err(AutomationError::InvalidMacro(
            "macro loop nesting exceeds maximum depth (8)".into(),
        ));
    }
    for s in steps {
        match s {
            MacroStep::Loop { iterations, body } => {
                if *iterations > 100_000 {
                    return Err(AutomationError::InvalidMacro(
                        "loop iterations capped at 100,000 for safety".into(),
                    ));
                }
                validate_steps(body, depth + 1)?;
            }
            MacroStep::NotifyWebhook { url, .. } => {
                let parsed = reqwest::Url::parse(url.trim()).map_err(|e| {
                    AutomationError::InvalidMacro(format!("invalid webhook URL `{url}`: {e}"))
                })?;
                if parsed.scheme() != "https" {
                    return Err(AutomationError::InvalidMacro(
                        "webhook URL must use https:// scheme (SSRF protection)".into(),
                    ));
                }
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err(AutomationError::InvalidMacro(
                        "webhook URL must not embed credentials".into(),
                    ));
                }
                let raw_host = parsed.host_str().unwrap_or("");
                let host = raw_host
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .to_ascii_lowercase();
                let is_blocked_v4 = |v4: std::net::Ipv4Addr| -> bool {
                    let o = v4.octets();
                    v4.is_loopback()
                        || v4.is_private()
                        || v4.is_link_local()
                        || v4.is_unspecified()
                        || v4.is_broadcast()
                        || v4.is_multicast()
                        || v4.is_documentation()
                        || (o[0] == 100 && (64..=127).contains(&o[1]))
                        || o[0] == 0
                        || o[0] >= 240
                };
                let blocked_host = if host.is_empty() {
                    true
                } else if let Ok(ip) = host.parse::<std::net::IpAddr>() {
                    match ip {
                        std::net::IpAddr::V4(v4) => is_blocked_v4(v4),
                        std::net::IpAddr::V6(v6) => {
                            let segs = v6.segments();
                            let is_ula = (segs[0] & 0xfe00) == 0xfc00;
                            let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
                            let mapped_blocked = v6.to_ipv4_mapped().is_some_and(is_blocked_v4);
                            v6.is_loopback()
                                || v6.is_unspecified()
                                || v6.is_multicast()
                                || is_ula
                                || is_link_local
                                || mapped_blocked
                        }
                    }
                } else {
                    host == "localhost"
                        || host.ends_with(".localhost")
                        || host.ends_with(".local")
                        || host.ends_with(".internal")
                        || host.ends_with(".home.arpa")
                        || !host.contains('.')
                };
                if blocked_host {
                    return Err(AutomationError::InvalidMacro(format!(
                        "webhook target `{host}` is a blocked loopback/private/metadata address"
                    )));
                }
            }
            MacroStep::WaitForImage { template_path, .. } => {
                let norm = template_path.replace('/', "\\").to_ascii_lowercase();
                if template_path.contains("..")
                    || template_path.contains('\0')
                    || norm.starts_with(r"\\")
                    || norm.starts_with(r"c:\windows")
                    || norm.starts_with(r"c:\programdata")
                {
                    return Err(AutomationError::InvalidMacro(format!(
                        "unsafe template_path rejected: `{template_path}`"
                    )));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Result of template-matching image recognition on a captured frame.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TemplateMatch {
    pub x: u32,
    pub y: u32,
    pub score: f32, // 1.0 = exact match, 0.0 = worst mismatch
}

/// Pure-Rust Sum-of-Absolute-Differences (SAD) template matcher (zero OpenCV bloat).
/// Uses a stride-2 coarse pass followed by local refinement for fast AFK frame matching.
pub fn find_template(
    haystack: &GrayImage,
    needle: &GrayImage,
    min_score: f32,
) -> Option<TemplateMatch> {
    let (hw, hh) = haystack.dimensions();
    let (nw, nh) = needle.dimensions();
    if nw == 0 || nh == 0 || nw > hw || nh > hh {
        return None;
    }

    let max_diff = (nw as u64) * (nh as u64) * 255;
    let max_allowed_sad = ((1.0 - min_score.clamp(0.0, 1.0)) * max_diff as f32) as u64;
    let mut best_sad = u64::MAX;
    let mut best_pos = (0u32, 0u32);

    let h_raw = haystack.as_raw();
    let n_raw = needle.as_raw();
    let hw_us = hw as usize;
    let nw_us = nw as usize;
    let nh_us = nh as usize;

    let step = if hw > 640 { 2 } else { 1 };
    let mut y = 0;
    while y <= hh - nh {
        let mut x = 0;
        while x <= hw - nw {
            let limit = best_sad.min(max_allowed_sad.saturating_add(1));
            if let Some(sad) = eval_sad_bounded(
                h_raw, hw_us, n_raw, nw_us, nh_us, x as usize, y as usize, limit,
            ) {
                if sad < best_sad {
                    best_sad = sad;
                    best_pos = (x, y);
                }
            }
            x += step;
        }
        y += step;
    }

    // Fine 1-pixel refinement around best coarse match
    if step > 1 && best_sad < u64::MAX {
        let x0 = best_pos.0.saturating_sub(1);
        let y0 = best_pos.1.saturating_sub(1);
        let x1 = (best_pos.0 + 1).min(hw - nw);
        let y1 = (best_pos.1 + 1).min(hh - nh);
        for ry in y0..=y1 {
            for rx in x0..=x1 {
                if let Some(sad) = eval_sad_bounded(
                    h_raw,
                    hw_us,
                    n_raw,
                    nw_us,
                    nh_us,
                    rx as usize,
                    ry as usize,
                    best_sad,
                ) {
                    if sad < best_sad {
                        best_sad = sad;
                        best_pos = (rx, ry);
                    }
                }
            }
        }
    }

    if best_sad <= max_allowed_sad {
        Some(TemplateMatch {
            x: best_pos.0,
            y: best_pos.1,
            score: 1.0 - (best_sad as f32 / max_diff as f32),
        })
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn eval_sad_bounded(
    h_raw: &[u8],
    hw: usize,
    n_raw: &[u8],
    nw: usize,
    nh: usize,
    ox: usize,
    oy: usize,
    limit: u64,
) -> Option<u64> {
    let mut sad = 0u64;
    for ny in 0..nh {
        let h_row = &h_raw[(oy + ny) * hw + ox..(oy + ny) * hw + ox + nw];
        let n_row = &n_raw[ny * nw..(ny + 1) * nw];
        for nx in 0..nw {
            sad += h_row[nx].abs_diff(n_row[nx]) as u64;
        }
        if sad >= limit {
            return None;
        }
    }
    Some(sad)
}

/// Explicit permission model for sandboxed automation plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginPermission {
    ReadScreen,
    SendInput,
    ManageApps,
    WebhookNotify,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub entrypoint: String,
    pub requested_permissions: Vec<PluginPermission>,
}

/// Verify that a plugin's requested permissions are within the user's granted sandbox boundary.
pub fn verify_plugin_sandbox(
    manifest: &PluginManifest,
    granted: &[PluginPermission],
) -> Result<()> {
    for req in &manifest.requested_permissions {
        if !granted.contains(req) {
            return Err(AutomationError::PermissionDenied(format!(
                "plugin `{}` requests ungranted permission `{:?}`",
                manifest.id, req
            )));
        }
    }
    Ok(())
}

/// Scheduled recurring task definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: Uuid,
    pub name: String,
    pub instance_id: Uuid,
    pub interval_secs: u64,
    pub macro_id: Uuid,
    pub enabled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;

    #[test]
    fn template_matcher_finds_exact_patch() {
        let mut screen = GrayImage::from_pixel(64, 64, Luma([20]));
        let mut needle = GrayImage::from_pixel(8, 8, Luma([200]));
        needle.put_pixel(3, 3, Luma([50]));
        for y in 0..8 {
            for x in 0..8 {
                screen.put_pixel(25 + x, 30 + y, *needle.get_pixel(x, y));
            }
        }
        let m = find_template(&screen, &needle, 0.98).expect("should match patch");
        assert_eq!((m.x, m.y), (25, 30));
        assert!(m.score > 0.999);
    }

    #[test]
    fn plugin_sandbox_rejects_ungranted_permissions() {
        let m = PluginManifest {
            id: "auto-farm".into(),
            name: "Auto Farm".into(),
            version: "1.0.0".into(),
            entrypoint: "plugin.wasm".into(),
            requested_permissions: vec![PluginPermission::ReadScreen, PluginPermission::SendInput],
        };
        assert!(verify_plugin_sandbox(&m, &[PluginPermission::ReadScreen]).is_err());
        assert!(verify_plugin_sandbox(
            &m,
            &[PluginPermission::ReadScreen, PluginPermission::SendInput]
        )
        .is_ok());
    }

    #[test]
    fn macro_validation_blocks_ssrf_webhooks_and_template_traversal() {
        let mk = |name: &str, steps: Vec<MacroStep>| MacroScript {
            id: Uuid::new_v4(),
            name: name.into(),
            description: String::new(),
            steps,
        };
        let s = mk(
            "BadWebhook",
            vec![MacroStep::NotifyWebhook {
                url: "http://127.0.0.1:47290/api/v1/host".into(),
                message: "ssrf".into(),
            }],
        );
        assert!(s.validate().is_err());

        let s2 = mk(
            "MetadataSsrf",
            vec![MacroStep::NotifyWebhook {
                url: "https://169.254.169.254/latest/meta-data".into(),
                message: "ssrf".into(),
            }],
        );
        assert!(s2.validate().is_err());

        let s3 = mk(
            "BadTemplate",
            vec![MacroStep::WaitForImage {
                template_path: "..\\..\\Windows\\win.ini".into(),
                threshold: 0.9,
                timeout_ms: 1000,
            }],
        );
        assert!(s3.validate().is_err());

        let ok = mk(
            "GoodMacro",
            vec![
                MacroStep::NotifyWebhook {
                    url: "https://hooks.example.com/notify".into(),
                    message: "done".into(),
                },
                MacroStep::WaitForImage {
                    template_path: "templates/victory.png".into(),
                    threshold: 0.95,
                    timeout_ms: 5000,
                },
            ],
        );
        assert!(ok.validate().is_ok());
    }
}
