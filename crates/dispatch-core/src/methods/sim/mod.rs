//! The iOS Simulator for agents and the app's Simulator pane: list, boot and
//! shut down devices, install, launch and open URLs with `xcrun simctl`, take
//! screenshots (`simctl io … screenshot`), and tap, swipe and type with `idb`
//! when it is installed. Without `idb` the input methods say what to install.
//!
//! Every method names a device by name or UDID; with none, the booted one.
//! Session-tier: a Claude Code or Codex session drives it over MCP (`sim_*`).

mod parse;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use base64::Engine as _;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use parse::Device;

/// What every device-taking method may name.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct On {
    /// A device's name (`iPhone 17 Pro`) or UDID. Default: the booted one.
    #[serde(default)]
    pub device: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShotParams {
    #[serde(default)]
    pub device: Option<String>,
    /// JPEG instead of PNG: a third of the bytes, for a live view.
    #[serde(default)]
    pub jpeg: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootParams {
    /// A device's name or UDID.
    pub device: String,
    /// Also open Simulator.app's window (default false: boots headless).
    #[serde(default)]
    pub window: bool,
    /// Wait until it is ready for installs and launches (default true).
    #[serde(default = "yes")]
    pub wait: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallParams {
    #[serde(default)]
    pub device: Option<String>,
    /// The built `.app` bundle's path.
    pub app: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LaunchParams {
    #[serde(default)]
    pub device: Option<String>,
    /// The app's bundle id.
    pub bundle_id: String,
    /// Arguments passed to the app.
    #[serde(default)]
    pub args: Vec<String>,
    /// Stop it first if it runs (default true).
    #[serde(default = "yes")]
    pub relaunch: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UrlParams {
    #[serde(default)]
    pub device: Option<String>,
    /// A URL or deep link.
    pub url: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TapParams {
    #[serde(default)]
    pub device: Option<String>,
    /// From the left edge, in device points (a screenshot's pixels over its `scale`).
    pub x: f64,
    /// From the top edge, in device points.
    pub y: f64,
    /// Hold this long, for a long press.
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwipeParams {
    #[serde(default)]
    pub device: Option<String>,
    pub x: f64,
    pub y: f64,
    pub x2: f64,
    pub y2: f64,
    /// How long the swipe takes (default 300).
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TypeParams {
    #[serde(default)]
    pub device: Option<String>,
    /// Typed into the focused field.
    pub text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildParams {
    #[serde(default)]
    pub device: Option<String>,
    /// The folder with the `.xcodeproj` or `.xcworkspace`.
    pub folder: String,
    /// The scheme to build (default: the only one, or the folder's name).
    #[serde(default)]
    pub scheme: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DeviceList {
    pub devices: Vec<Device>,
    /// Whether `idb` is installed: tapping, swiping and typing need it.
    pub input: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Screenshot {
    pub udid: String,
    /// The image, base64.
    pub data: String,
    /// `image/png` or `image/jpeg`.
    pub mime_type: String,
    /// In pixels.
    pub width: u32,
    pub height: u32,
    /// Pixels per point, when `idb` says (taps are in points).
    pub scale: Option<f64>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Done {
    pub udid: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Built {
    pub udid: String,
    /// The built `.app`.
    pub app: String,
    pub bundle_id: Option<String>,
    /// The build log's last lines.
    pub log: String,
}

/// Runs a program, failing with its own words when it fails, and killing it
/// past `limit`: the core answers a connection's calls in order, so one hung
/// `simctl` (a headless `openurl` can wait forever) would stall every call
/// after it.
fn run_for(program: &str, args: &[&str], limit: Duration) -> Result<Output, RpcError> {
    use std::process::Stdio;
    use std::time::Instant;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| RpcError::new(ErrorKind::Unavailable, format!("run `{program}`: {err}")))?;
    // Read both pipes on threads, so a chatty program can't fill one and block.
    let pipe = |p: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = p {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = pipe(child.stdout.take().map(|p| Box::new(p) as _));
    let err = pipe(child.stderr.take().map(|p| Box::new(p) as _));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|e| RpcError::internal(e.to_string()))?
        {
            break status;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RpcError::new(
                ErrorKind::Unavailable,
                format!(
                    "`{program} {}` took over {}s and was stopped",
                    args.join(" "),
                    limit.as_secs()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    };
    if output.status.success() {
        return Ok(output);
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(RpcError::new(
        ErrorKind::Internal,
        format!("`{program} {}` failed: {}", args.join(" "), said.trim()),
    ))
}

/// Most calls: a minute at most.
fn run(program: &str, args: &[&str]) -> Result<Output, RpcError> {
    run_for(program, args, Duration::from_secs(60))
}

fn simctl(args: &[&str]) -> Result<Output, RpcError> {
    simctl_for(args, Duration::from_secs(60))
}

fn simctl_for(args: &[&str], limit: Duration) -> Result<Output, RpcError> {
    let mut all = vec!["simctl"];
    all.extend_from_slice(args);
    run_for("xcrun", &all, limit)
}

/// The simulators and their state.
pub fn devices() -> Result<Vec<Device>, RpcError> {
    let out = simctl(&["list", "devices", "--json"])?;
    parse::devices(&out.stdout)
}

/// `idb`, when it is installed and works: on PATH or where `pipx` puts it,
/// and `idb list-targets` answers (a companion built for another CPU fails
/// there). Probed once a minute at most.
fn idb() -> Option<PathBuf> {
    use std::sync::Mutex;
    use std::time::Instant;
    static PROBE: Mutex<Option<(Instant, Option<PathBuf>)>> = Mutex::new(None);
    let mut probe = PROBE.lock().ok()?;
    if let Some((at, found)) = probe.as_ref()
        && at.elapsed() < Duration::from_secs(60)
    {
        return found.clone();
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let found = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .chain(home.map(|h| h.join(".local/bin")))
        .chain([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ])
        .map(|d| d.join("idb"))
        .find(|p| p.is_file())
        .filter(|p| {
            run_for(
                &p.to_string_lossy(),
                &["list-targets"],
                Duration::from_secs(10),
            )
            .is_ok()
        });
    *probe = Some((Instant::now(), found.clone()));
    found
}

fn need_idb() -> Result<PathBuf, RpcError> {
    idb().ok_or_else(|| {
        RpcError::new(
            ErrorKind::Unavailable,
            "tapping, swiping and typing need idb, which isn't installed or doesn't run here",
        )
        .hint(
            "Install it for this Mac's CPU: `brew install facebook/fb/idb-companion` and \
             `pipx install fb-idb`; `idb list-targets` must run. Screenshots, launching and \
             URLs work without it.",
        )
    })
}

fn device(asked: Option<&str>) -> Result<Device, RpcError> {
    parse::pick(&devices()?, asked)
}

fn booted(asked: Option<&str>) -> Result<Device, RpcError> {
    let d = device(asked)?;
    if d.state != "Booted" {
        return Err(
            RpcError::new(ErrorKind::Conflict, format!("{} isn't booted", d.name))
                .hint("Boot it with sim.boot (MCP: sim_boot)."),
        );
    }
    Ok(d)
}

fn idb_ui(udid: &str, args: &[&str]) -> Result<(), RpcError> {
    let idb = need_idb()?;
    // The device first; `sim.type` puts `--` before its text, and points are never negative,
    // so nothing an agent passes reads as a flag.
    let mut all = vec!["ui", args[0], "--udid", udid];
    all.extend_from_slice(&args[1..]);
    run(&idb.to_string_lossy(), &all).map(|_| ())
}

/// Pixels per point from `idb describe`, kept per device.
fn scale(udid: &str) -> Option<f64> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static SCALES: Mutex<Option<HashMap<String, f64>>> = Mutex::new(None);
    // No working idb: no taps either, so no scale to know.
    if let Some(s) = SCALES
        .lock()
        .ok()?
        .as_ref()
        .and_then(|m| m.get(udid).copied())
    {
        return Some(s);
    }
    let idb = idb()?;
    let out = run(
        &idb.to_string_lossy(),
        &["describe", "--json", "--udid", udid],
    )
    .ok()?;
    let s = parse::density(&out.stdout)?;
    SCALES
        .lock()
        .ok()?
        .get_or_insert_with(HashMap::new)
        .insert(udid.into(), s);
    Some(s)
}

fn screenshot(p: &ShotParams) -> Result<Screenshot, RpcError> {
    let d = booted(p.device.as_deref())?;
    let kind = if p.jpeg { "jpeg" } else { "png" };
    let file = std::env::temp_dir().join(format!("dispatch-sim-{}.{kind}", kernel::random_hex(6)));
    let path = file.to_string_lossy().into_owned();
    let taken = simctl(&[
        "io",
        &d.udid,
        "screenshot",
        &format!("--type={kind}"),
        &path,
    ]);
    let bytes = taken.and_then(|_| {
        std::fs::read(&file)
            .map_err(|err| RpcError::internal(format!("read the screenshot: {err}")))
    });
    let _ = std::fs::remove_file(&file);
    let bytes = bytes?;
    let (width, height) = parse::image_size(&bytes).unwrap_or((0, 0));
    Ok(Screenshot {
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        mime_type: format!("image/{kind}"),
        width,
        height,
        scale: scale(&d.udid),
        udid: d.udid,
    })
}

fn boot(p: &BootParams) -> Result<Done, RpcError> {
    let d = device(Some(&p.device))?;
    if d.state != "Booted" {
        simctl(&["boot", &d.udid])?;
    }
    if p.wait {
        simctl_for(&["bootstatus", &d.udid, "-b"], Duration::from_secs(180))?;
    }
    if p.window {
        let _ = run(
            "open",
            &["-a", "Simulator", "--args", "-CurrentDeviceUDID", &d.udid],
        );
    }
    Ok(Done { udid: d.udid })
}

/// A build runs the project's own scripts in the core, outside an agent's
/// sandbox: a session builds only inside its own folder, symlinks followed.
fn check_folder(ctx: &Ctx<'_>, folder: &str) -> Result<PathBuf, RpcError> {
    let real = std::fs::canonicalize(folder)
        .map_err(|err| RpcError::invalid_params(format!("read {folder}: {err}")))?;
    let Some(n) = ctx.caller.session_row() else {
        return Ok(real);
    };
    let cwd = ctx.kernel.read(|c| {
        c.query_row("SELECT cwd FROM sessions WHERE n = ?1", [n], |r| {
            r.get::<_, Option<String>>(0)
        })
        .map_err(|err| RpcError::internal(format!("read the session: {err}")))
    })?;
    match cwd {
        Some(c) if parse::inside(&real, Path::new(&c)) => Ok(real),
        c => Err(RpcError::new(
            ErrorKind::Forbidden,
            format!(
                "a session builds only inside its own folder ({})",
                c.unwrap_or_default()
            ),
        )),
    }
}

fn build(ctx: &Ctx<'_>, p: BuildParams) -> Result<Built, RpcError> {
    let folder = check_folder(ctx, &p.folder)?;
    if p.scheme.as_deref().is_some_and(|s| s.starts_with('-')) {
        return Err(RpcError::invalid_params("a scheme can't start with `-`"));
    }
    let d = booted(p.device.as_deref())?;
    let folder = folder.as_path();
    let found = std::fs::read_dir(folder)
        .map_err(|err| RpcError::invalid_params(format!("read {}: {err}", p.folder)))?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let (flag, container) = parse::container(&found).ok_or_else(|| {
        RpcError::invalid_params(format!("no .xcworkspace or .xcodeproj in {}", p.folder))
    })?;
    let scheme = p.scheme.unwrap_or_else(|| {
        container
            .rsplit_once('.')
            .map_or(container.clone(), |(s, _)| s.to_owned())
    });
    let derived =
        std::env::temp_dir().join(format!("dispatch-sim-build-{}", parse::slug(&p.folder)));
    let destination = format!("platform=iOS Simulator,id={}", d.udid);
    let out = Command::new("xcodebuild")
        .current_dir(folder)
        .args([
            flag,
            container.as_str(),
            "-scheme",
            &scheme,
            "-destination",
            &destination,
        ])
        .arg("-derivedDataPath")
        .arg(&derived)
        .arg("build")
        .output()
        .map_err(|err| RpcError::new(ErrorKind::Unavailable, format!("run xcodebuild: {err}")))?;
    let log = parse::tail(&String::from_utf8_lossy(&out.stdout), 30);
    if !out.status.success() {
        let err = parse::tail(&String::from_utf8_lossy(&out.stderr), 15);
        return Err(RpcError::new(
            ErrorKind::Internal,
            format!("the build failed:\n{log}\n{err}"),
        ));
    }
    let products = derived.join("Build/Products");
    let app = std::fs::read_dir(&products)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .ends_with("-iphonesimulator")
        })
        .flat_map(|e| {
            std::fs::read_dir(e.path())
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
        })
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "app"))
        .ok_or_else(|| RpcError::new(ErrorKind::Internal, "the build made no .app"))?;
    let plist = app.join("Info.plist");
    let bundle_id = run(
        "/usr/libexec/PlistBuddy",
        &["-c", "Print :CFBundleIdentifier", &plist.to_string_lossy()],
    )
    .ok()
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    Ok(Built {
        udid: d.udid,
        app: app.to_string_lossy().into_owned(),
        bundle_id,
        log,
    })
}

pub fn register(table: &mut MethodTable) {
    let session = |table: &mut MethodTable, def: kernel::methods::MethodDef| {
        let name = def.name;
        table.add(def);
        table.set_access(name, Access::Session);
    };
    session(
        table,
        method(
            "sim.list",
            "List the iOS simulators and their state, and whether tapping works (`idb`).",
            |_, _: On| {
                Ok(DeviceList {
                    devices: devices()?,
                    input: idb().is_some(),
                })
            },
        )
        .reads(),
    );
    session(
        table,
        method(
            "sim.boot",
            "Boot a simulator and wait until it is ready (headless unless `window`).",
            |_, p: BootParams| boot(&p),
        )
        .positional(&["device"]),
    );
    session(
        table,
        method("sim.shutdown", "Shut a simulator down.", |_, p: On| {
            let d = booted(p.device.as_deref())?;
            simctl(&["shutdown", &d.udid])?;
            Ok(Done { udid: d.udid })
        }),
    );
    session(
        table,
        method(
            "sim.build",
            "Build an Xcode project's app for a booted simulator (`xcodebuild`), answering with \
             the `.app` to install and its bundle id. Takes as long as the build. A session \
             builds only inside its own folder.",
            build,
        )
        .positional(&["folder"]),
    );
    session(
        table,
        method(
            "sim.install",
            "Install a built `.app` on a booted simulator.",
            |_, p: InstallParams| {
                let d = booted(p.device.as_deref())?;
                simctl(&["install", &d.udid, &p.app])?;
                Ok(Done { udid: d.udid })
            },
        )
        .positional(&["app"]),
    );
    session(
        table,
        method(
            "sim.launch",
            "Launch an installed app by its bundle id.",
            |_, p: LaunchParams| {
                let d = booted(p.device.as_deref())?;
                let mut args = vec!["launch"];
                if p.relaunch {
                    args.push("--terminate-running-process");
                }
                args.extend([d.udid.as_str(), p.bundle_id.as_str()]);
                args.extend(p.args.iter().map(String::as_str));
                simctl(&args)?;
                Ok(Done { udid: d.udid })
            },
        )
        .positional(&["bundle_id"]),
    );
    session(
        table,
        method(
            "sim.openurl",
            "Open a URL or deep link on a booted simulator.",
            |_, p: UrlParams| {
                let d = booted(p.device.as_deref())?;
                simctl_for(&["openurl", &d.udid, &p.url], Duration::from_secs(15))?;
                Ok(Done { udid: d.udid })
            },
        )
        .positional(&["url"]),
    );
    register_screen(table, session);
}

/// The screen: what it shows and the input methods (`idb`).
fn register_screen(
    table: &mut MethodTable,
    session: impl Fn(&mut MethodTable, kernel::methods::MethodDef),
) {
    session(
        table,
        method(
            "sim.screenshot",
            "A booted simulator's screen as a PNG or JPEG (base64), its size in pixels, and \
             its pixels per point when `idb` works (taps are in points).",
            |_, p: ShotParams| screenshot(&p),
        )
        .reads(),
    );
    session(
        table,
        method(
            "sim.tap",
            "Tap a booted simulator's screen at a point (needs `idb`).",
            |_, p: TapParams| {
                let d = booted(p.device.as_deref())?;
                let (x, y) = (
                    format!("{:.0}", p.x.max(0.0)),
                    format!("{:.0}", p.y.max(0.0)),
                );
                let mut args = vec!["tap", x.as_str(), y.as_str()];
                let secs = p
                    .duration_ms
                    .map(|ms| format!("{:.3}", Duration::from_millis(ms).as_secs_f64()));
                if let Some(s) = secs.as_deref() {
                    args.extend(["--duration", s]);
                }
                idb_ui(&d.udid, &args)?;
                Ok(Done { udid: d.udid })
            },
        ),
    );
    session(
        table,
        method(
            "sim.swipe",
            "Swipe from one point to another (needs `idb`).",
            |_, p: SwipeParams| {
                let d = booted(p.device.as_deref())?;
                let n = |v: f64| format!("{:.0}", v.max(0.0));
                let (x, y, x2, y2) = (n(p.x), n(p.y), n(p.x2), n(p.y2));
                let secs = format!(
                    "{:.3}",
                    Duration::from_millis(p.duration_ms.unwrap_or(300)).as_secs_f64()
                );
                idb_ui(&d.udid, &["swipe", &x, &y, &x2, &y2, "--duration", &secs])?;
                Ok(Done { udid: d.udid })
            },
        ),
    );
    session(
        table,
        method(
            "sim.type",
            "Type text into the focused field (needs `idb`).",
            |_, p: TypeParams| {
                let d = booted(p.device.as_deref())?;
                idb_ui(&d.udid, &["text", "--", &p.text])?;
                Ok(Done { udid: d.udid })
            },
        )
        .positional(&["text"]),
    );
}
