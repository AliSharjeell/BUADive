//! Reading on-screen controls through the macOS Accessibility API.

use anyhow::{Result, bail};
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::geometry::{CGPoint, CGSize};
use serde::Serialize;
use std::ffi::c_void;

type AXUIElementRef = CFTypeRef;
const AX_POINT: u32 = 1;
const AX_SIZE: u32 = 2;
const MAX_DEPTH: usize = 60;
const MAX_VISITED: usize = 5000;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(e: AXUIElementRef, name: CFStringRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(e: AXUIElementRef, name: CFStringRef, value: CFTypeRef) -> i32;
    fn AXUIElementCopyElementAtPosition(e: AXUIElementRef, x: f32, y: f32, out: *mut AXUIElementRef) -> i32;
    fn AXUIElementSetMessagingTimeout(e: AXUIElementRef, seconds: f32) -> i32;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
}

pub fn is_trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

fn attribute(element: &CFType, name: &str) -> Option<CFType> {
    let name = CFString::new(name);
    let mut out: CFTypeRef = std::ptr::null();
    let error = unsafe {
        AXUIElementCopyAttributeValue(element.as_CFTypeRef(), name.as_concrete_TypeRef(), &mut out)
    };
    (error == 0 && !out.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(out) })
}

fn text(element: &CFType, name: &str) -> Option<String> {
    let value = attribute(element, name)?;
    if let Some(string) = value.downcast::<CFString>() {
        return Some(string.to_string());
    }
    value.downcast::<CFNumber>().and_then(|n| n.to_i64()).map(|n| n.to_string())
}

fn children(element: &CFType) -> Vec<CFType> {
    let Some(value) = attribute(element, "AXChildren") else {
        return Vec::new();
    };
    if !value.instance_of::<CFArray>() {
        return Vec::new();
    }
    let array: CFArray<*const c_void> =
        unsafe { CFArray::wrap_under_get_rule(value.as_CFTypeRef().cast()) };
    array.iter().map(|item| unsafe { CFType::wrap_under_get_rule(*item) }).collect()
}

fn frame(element: &CFType) -> Option<(f64, f64, f64, f64)> {
    let position = attribute(element, "AXPosition")?;
    let size = attribute(element, "AXSize")?;
    let mut point = CGPoint::new(0.0, 0.0);
    let mut extent = CGSize::new(0.0, 0.0);
    let ok = unsafe {
        AXValueGetValue(position.as_CFTypeRef(), AX_POINT, (&raw mut point).cast()) != 0
            && AXValueGetValue(size.as_CFTypeRef(), AX_SIZE, (&raw mut extent).cast()) != 0
    };
    ok.then_some((point.x, point.y, extent.width, extent.height))
}

/// Same short role names as the Windows build (crates/buadive-uia).
fn short_role(role: &str) -> Option<&'static str> {
    Some(match role {
        "AXButton" | "AXMenuButton" => "btn",
        "AXTextField" | "AXTextArea" | "AXSearchField" => "edit",
        "AXLink" => "link",
        "AXCheckBox" => "chk",
        "AXRadioButton" => "rad",
        "AXComboBox" | "AXPopUpButton" => "combo",
        "AXSlider" => "slider",
        "AXMenuItem" => "item",
        "AXStaticText" | "AXHeading" => "text",
        _ => return None,
    })
}

#[derive(Debug, Serialize)]
pub struct Node {
    pub id: String,
    pub role: &'static str,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Center, in the point coordinates that `click` takes.
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub focused: bool,
    pub enabled: bool,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub app: String,
    pub window: String,
    /// Window edges (left, top, right, bottom); clicks outside them hit something else.
    pub bounds: Option<[i32; 4]>,
    pub truncated: bool,
    pub nodes: Vec<Node>,
}

fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &flat[..end]),
        None => flat,
    }
}

impl Snapshot {
    pub fn to_text(&self) -> String {
        let mut out = format!("WIN: \"{}\" ({})", clip(&self.window, 70), self.app);
        if let Some([left, top, right, bottom]) = self.bounds {
            out += &format!(" [{left},{top}..{right},{bottom}]");
        }
        out.push('\n');
        for node in &self.nodes {
            out += &format!("{} {} \"{}\"", node.id, node.role, clip(&node.name, 60));
            if let Some(value) = &node.value {
                out += &format!(" ={:?}", clip(value, 60));
            }
            out += &format!(" @{},{}", node.x, node.y);
            if node.focused {
                out += " *focus";
            }
            if !node.enabled {
                out += " off";
            }
            out.push('\n');
        }
        if self.truncated {
            out += "(list cut short; raise --max)\n";
        }
        out
    }
}

fn is_secure(element: &CFType) -> bool {
    text(element, "AXSubrole").as_deref() == Some("AXSecureTextField")
}

pub fn focused_is_secure() -> bool {
    let system = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateSystemWide()) };
    attribute(&system, "AXFocusedUIElement").is_some_and(|e| is_secure(&e))
}

/// Name of whatever is under a point, for judging clicks that name no control.
pub fn label_at(x: f64, y: f64) -> String {
    let system = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateSystemWide()) };
    let mut out: AXUIElementRef = std::ptr::null();
    let error = unsafe {
        AXUIElementCopyElementAtPosition(system.as_CFTypeRef(), x as f32, y as f32, &mut out)
    };
    if error != 0 || out.is_null() {
        return String::new();
    }
    let element = unsafe { CFType::wrap_under_create_rule(out) };
    ["AXTitle", "AXDescription"]
        .iter()
        .find_map(|a| text(&element, a).filter(|s| !s.trim().is_empty()))
        .unwrap_or_default()
}

fn flag(element: &CFType, name: &str) -> Option<bool> {
    attribute(element, name)?.downcast::<CFBoolean>().map(bool::from)
}

pub fn snapshot(pid: i32, app_name: &str, max: usize) -> Result<Snapshot> {
    let app = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateApplication(pid)) };
    unsafe {
        AXUIElementSetMessagingTimeout(app.as_CFTypeRef(), 1.0);
        // Chromium and Electron only build their tree once asked.
        let key = CFString::new("AXManualAccessibility");
        AXUIElementSetAttributeValue(
            app.as_CFTypeRef(),
            key.as_concrete_TypeRef(),
            CFBoolean::true_value().as_CFTypeRef(),
        );
    }
    let Some(window) = attribute(&app, "AXFocusedWindow").or_else(|| attribute(&app, "AXMainWindow"))
    else {
        bail!("'{app_name}' has no focused window that Accessibility can read");
    };
    let mut snapshot = Snapshot {
        app: app_name.to_string(),
        window: text(&window, "AXTitle").unwrap_or_default(),
        bounds: None,
        truncated: false,
        nodes: Vec::new(),
    };
    let bounds = frame(&window);
    snapshot.bounds = bounds.map(|(x, y, w, h)| [x as i32, y as i32, (x + w) as i32, (y + h) as i32]);
    let mut stack = vec![(window, 0usize)];
    let mut visited = 0;
    while let Some((element, depth)) = stack.pop() {
        visited += 1;
        if visited > MAX_VISITED || snapshot.nodes.len() >= max {
            snapshot.truncated = true;
            break;
        }
        if depth < MAX_DEPTH {
            stack.extend(children(&element).into_iter().rev().map(|c| (c, depth + 1)));
        }
        let Some(role) = text(&element, "AXRole").and_then(|r| short_role(&r)) else {
            continue;
        };
        let Some((x, y, w, h)) = frame(&element) else {
            continue;
        };
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let outside = bounds.is_some_and(|(bx, by, bw, bh)| {
            cx < bx || cy < by || cx > bx + bw || cy > by + bh
        });
        if w <= 0.0 || h <= 0.0 || outside {
            continue;
        }
        let value = if is_secure(&element) { None } else { text(&element, "AXValue") };
        let mut name = ["AXTitle", "AXDescription", "AXPlaceholderValue"]
            .iter()
            .find_map(|a| text(&element, a).filter(|s| !s.trim().is_empty()))
            .unwrap_or_default();
        let mut value = value.filter(|v| !v.is_empty());
        if role == "text" && name.is_empty() {
            name = value.take().unwrap_or_default();
        }
        if role == "text" && name.trim().is_empty() {
            continue;
        }
        snapshot.nodes.push(Node {
            id: format!("e{}", snapshot.nodes.len() + 1),
            role,
            name,
            value,
            x: cx as i32,
            y: cy as i32,
            w: w as i32,
            h: h as i32,
            focused: flag(&element, "AXFocused").unwrap_or(false),
            enabled: flag(&element, "AXEnabled").unwrap_or(true),
        });
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_compact_lines() {
        let snapshot = Snapshot {
            app: "Notes".into(),
            window: "All Notes".into(),
            bounds: Some([0, 0, 800, 600]),
            truncated: false,
            nodes: vec![Node {
                id: "e1".into(),
                role: "edit",
                name: "Search".into(),
                value: Some("line\nbreak".into()),
                x: 10,
                y: 20,
                w: 4,
                h: 2,
                focused: true,
                enabled: true,
            }],
        };
        assert_eq!(
            snapshot.to_text(),
            "WIN: \"All Notes\" (Notes) [0,0..800,600]\ne1 edit \"Search\" =\"line break\" @10,20 *focus\n"
        );
    }

    #[test]
    fn clips_on_character_boundaries() {
        assert_eq!(clip("héllo", 2), "hé…");
        assert_eq!(short_role("AXGroup"), None);
    }
}
