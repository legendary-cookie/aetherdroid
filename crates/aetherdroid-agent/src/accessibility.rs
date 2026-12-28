//! Pure-Rust Android `uiautomator dump` XML accessibility tree parser.
//!
//! Zero external XML crate dependencies: parses `<node ... />` attributes cleanly,
//! decodes standard XML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`),
//! parses `[left,top][right,bottom]` bounds, and provides fast semantic lookup
//! by visible text, `content-desc`, or `resource-id`.

use aetherdroid_contracts::{UiBounds, UiNode};

/// Parse Android `uiautomator` hierarchy XML into structured [`UiNode`] entries.
/// Handles quoted `>` inside attribute values, `<node` word boundaries, and named/numeric entities.
pub fn parse_uiautomator_xml(xml: &str) -> Vec<UiNode> {
    let mut nodes = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<node") {
        let after = &rest[pos + 5..];
        let Some(first_ch) = after.chars().next() else {
            break;
        };
        if !(first_ch.is_ascii_whitespace() || first_ch == '/' || first_ch == '>') {
            rest = after;
            continue;
        }
        let Some(end) = find_tag_end(after) else {
            break;
        };
        let tag_body = &after[..end];
        let attrs = parse_xml_attrs(tag_body);
        if let Some(bounds) = attrs.get("bounds").and_then(|b| parse_bounds(b)) {
            nodes.push(UiNode {
                text: attrs.get("text").cloned().unwrap_or_default(),
                content_desc: attrs.get("content-desc").cloned().unwrap_or_default(),
                resource_id: attrs.get("resource-id").cloned().unwrap_or_default(),
                class_name: attrs
                    .get("class")
                    .map(|c| c.rsplit('.').next().unwrap_or(c).to_string())
                    .unwrap_or_default(),
                package_name: attrs.get("package").cloned().unwrap_or_default(),
                clickable: attrs.get("clickable").is_some_and(|v| v == "true"),
                enabled: attrs.get("enabled").is_none_or(|v| v == "true"),
                focused: attrs.get("focused").is_some_and(|v| v == "true"),
                bounds,
            });
        }
        rest = &after[end + 1..];
    }
    nodes
}

fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, b) in s.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(idx),
            None => {}
        }
    }
    None
}

/// Case-insensitive substring lookup matching either `text` or `content_desc`.
pub fn find_nodes_by_text<'a>(nodes: &'a [UiNode], query: &str) -> Vec<&'a UiNode> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    nodes
        .iter()
        .filter(|n| {
            n.text.to_ascii_lowercase().contains(&q)
                || n.content_desc.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

/// Prefer enabled & clickable nodes over disabled or non-clickable labels when tapping by text.
pub fn find_actionable_node_by_text<'a>(nodes: &'a [UiNode], query: &str) -> Option<&'a UiNode> {
    let matches = find_nodes_by_text(nodes, query);
    if let Some(best) = matches.iter().copied().find(|n| n.enabled && n.clickable) {
        return Some(best);
    }
    matches.into_iter().find(|n| n.enabled)
}

pub fn find_nodes_by_resource_id<'a>(nodes: &'a [UiNode], resource_id: &str) -> Vec<&'a UiNode> {
    let q = resource_id.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    nodes
        .iter()
        .filter(|n| n.resource_id.to_ascii_lowercase().contains(&q))
        .collect()
}

/// Compact token-efficient text summary for LLM / MCP `read_accessibility_tree`.
pub fn format_compact_tree(nodes: &[UiNode]) -> String {
    let mut lines = Vec::new();
    for n in nodes {
        if n.text.is_empty() && n.content_desc.is_empty() && !n.clickable {
            continue;
        }
        let label = if !n.text.is_empty() {
            n.text.as_str()
        } else if !n.content_desc.is_empty() {
            n.content_desc.as_str()
        } else {
            n.resource_id.as_str()
        };
        let (cx, cy) = n.bounds.center();
        lines.push(format!(
            "{} {:<16} {:<36} @({}, {})",
            if n.clickable { "*" } else { " " },
            n.class_name,
            label,
            cx,
            cy
        ));
    }
    if lines.is_empty() {
        "no interactive or labeled nodes on screen".into()
    } else {
        lines.join("\n")
    }
}

fn parse_bounds(raw: &str) -> Option<UiBounds> {
    // Format: "[left,top][right,bottom]"
    let nums: Vec<i32> = raw
        .split(|c: char| !c.is_ascii_digit() && c != '-')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<i32>().ok())
        .collect();
    if nums.len() == 4 {
        Some(UiBounds {
            left: nums[0],
            top: nums[1],
            right: nums[2],
            bottom: nums[3],
        })
    } else {
        None
    }
}

fn parse_xml_attrs(body: &str) -> std::collections::BTreeMap<String, String> {
    let mut map = std::collections::BTreeMap::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key = &body[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            continue;
        }
        let quote = bytes[i];
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let val = decode_xml_entities(&body[val_start..i]);
        if i < bytes.len() {
            i += 1;
        }
        if !key.is_empty() {
            map.insert(key.to_string(), val);
        }
    }
    map
}

fn decode_xml_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let ent = &after[..semi];
            let decoded = match ent {
                "amp" => Some('&'.to_string()),
                "lt" => Some('<'.to_string()),
                "gt" => Some('>'.to_string()),
                "quot" => Some('"'.to_string()),
                "apos" => Some('\''.to_string()),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                }
                _ if ent.starts_with('#') => ent[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => None,
            };
            if let Some(rep) = decoded {
                out.push_str(&rep);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_uiautomator_nodes_entities_quoted_gt_and_prefers_actionable() {
        let xml = r#"<hierarchy rotation="0"><nodeList/><node text="Play &amp;lt;1&gt; &#x2192;" resource-id="com.demo:id/disabled" class="android.widget.Button" clickable="true" enabled="false" bounds="[0,0][100,100]" /><node text="Play &amp; Win" resource-id="com.demo:id/start" class="android.widget.Button" package="com.demo" content-desc="Launch" clickable="true" enabled="true" focused="false" bounds="[100,200][300,400]" /></hierarchy>"#;
        let nodes = parse_uiautomator_xml(xml);
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].text, "Play &lt;1> →");
        assert_eq!(nodes[1].text, "Play & Win");
        assert_eq!(nodes[1].class_name, "Button");
        assert_eq!(nodes[1].bounds.center(), (200, 300));
        // Actionable lookup skips disabled first match and returns enabled+clickable button
        let chosen = find_actionable_node_by_text(&nodes, "play").unwrap();
        assert_eq!(chosen.resource_id, "com.demo:id/start");
        assert_eq!(find_nodes_by_resource_id(&nodes, "id/start").len(), 1);
    }
}
