//! What `simctl` and `idb` print, read. Pure, so the tests need no simulator.

use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

/// One simulator.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Device {
    pub udid: String,
    pub name: String,
    /// `Booted`, `Shutdown`, …
    pub state: String,
    /// `iOS 26.4`.
    pub runtime: String,
}

/// `simctl list devices --json`: the available devices, booted first, then iOS
/// before other platforms, newest runtime first.
pub fn devices(json: &[u8]) -> Result<Vec<Device>, RpcError> {
    let v: Value = serde_json::from_slice(json)
        .map_err(|err| RpcError::internal(format!("read simctl's device list: {err}")))?;
    let mut out = Vec::new();
    for (runtime, list) in v["devices"].as_object().into_iter().flatten() {
        let runtime = runtime_name(runtime);
        for d in list.as_array().into_iter().flatten() {
            if d["isAvailable"] == Value::Bool(false) {
                continue;
            }
            let text = |k: &str| d[k].as_str().unwrap_or_default().to_owned();
            out.push(Device {
                udid: text("udid"),
                name: text("name"),
                state: text("state"),
                runtime: runtime.clone(),
            });
        }
    }
    out.sort_by(|a, b| {
        (b.state == "Booted")
            .cmp(&(a.state == "Booted"))
            .then_with(|| {
                b.runtime
                    .starts_with("iOS")
                    .cmp(&a.runtime.starts_with("iOS"))
            })
            .then_with(|| version(&b.runtime).cmp(&version(&a.runtime)))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

/// `com.apple.CoreSimulator.SimRuntime.iOS-26-4` → `iOS 26.4`.
fn runtime_name(id: &str) -> String {
    let tail = id.rsplit('.').next().unwrap_or(id);
    match tail.split_once('-') {
        Some((os, v)) => format!("{os} {}", v.replace('-', ".")),
        None => tail.to_owned(),
    }
}

fn version(runtime: &str) -> Vec<u32> {
    runtime
        .rsplit(' ')
        .next()
        .unwrap_or_default()
        .split('.')
        .filter_map(|n| n.parse().ok())
        .collect()
}

/// The device asked for (by UDID, then exact name, then name ignoring case),
/// or the booted one when none is named.
pub fn pick(devices: &[Device], asked: Option<&str>) -> Result<Device, RpcError> {
    let found = match asked.map(str::trim).filter(|a| !a.is_empty()) {
        Some(a) => devices
            .iter()
            .find(|d| d.udid.eq_ignore_ascii_case(a))
            .or_else(|| devices.iter().find(|d| d.name == a))
            .or_else(|| devices.iter().find(|d| d.name.eq_ignore_ascii_case(a))),
        None => devices.iter().find(|d| d.state == "Booted"),
    };
    found.cloned().ok_or_else(|| match asked {
        Some(a) => RpcError::not_found(format!("no simulator `{a}`")).hint("sim.list shows them."),
        None => RpcError::not_found("no simulator is booted")
            .hint("Boot one with sim.boot (MCP: sim_boot)."),
    })
}

/// A PNG's or JPEG's width and height, from its header.
pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    png_size(bytes).or_else(|| jpeg_size(bytes))
}

/// A PNG's width and height, from its header.
pub fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return None;
    }
    let n = |at: usize| u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]);
    Some((n(16), n(20)))
}

/// A JPEG's width and height, from its first start-of-frame marker.
pub fn jpeg_size(jpg: &[u8]) -> Option<(u32, u32)> {
    if jpg.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut at = 2;
    while at + 9 < jpg.len() {
        if jpg[at] != 0xFF {
            return None;
        }
        let marker = jpg[at + 1];
        let len = usize::from(u16::from_be_bytes([jpg[at + 2], jpg[at + 3]]));
        // SOF0..SOF15, but not DHT (C4), JPG (C8) or DAC (CC).
        if (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker) {
            let h = u16::from_be_bytes([jpg[at + 5], jpg[at + 6]]);
            let w = u16::from_be_bytes([jpg[at + 7], jpg[at + 8]]);
            return Some((u32::from(w), u32::from(h)));
        }
        at += 2 + len;
    }
    None
}

/// `idb describe --json`: pixels per point.
pub fn density(json: &[u8]) -> Option<f64> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let s = &v["screen_dimensions"];
    s["density"].as_f64().filter(|d| *d > 0.0).or_else(|| {
        let px = s["width"].as_f64()?;
        let pt = s["width_points"].as_f64().filter(|p| *p > 0.0)?;
        Some(px / pt)
    })
}

/// Which `xcodebuild` flag and container a folder's entries give: a workspace
/// before a project (`CocoaPods` and `SwiftPM` keep the workspace current).
pub fn container(entries: &[String]) -> Option<(&'static str, String)> {
    let mut sorted = entries.to_vec();
    sorted.sort();
    sorted
        .iter()
        .find(|e| e.ends_with(".xcworkspace"))
        .map(|w| ("-workspace", w.clone()))
        .or_else(|| {
            sorted
                .iter()
                .find(|e| e.ends_with(".xcodeproj"))
                .map(|p| ("-project", p.clone()))
        })
}

/// A folder as a file-name-safe word, for its build folder.
pub fn slug(folder: &str) -> String {
    folder
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .rev()
        .take(60)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

/// The last `n` lines.
pub fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Whether `path` is `root` or inside it, both already resolved.
pub fn inside(path: &std::path::Path, root: &std::path::Path) -> bool {
    terminals::platform::canonical(root).is_ok_and(|root| path.starts_with(root))
}
