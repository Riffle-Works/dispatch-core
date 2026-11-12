//! `dispatch-core terminal attach`: put this terminal on a held one. Keys go
//! up as `terminal.input`, the screen comes down as `terminal.output`, and
//! Ctrl-\ detaches. The program keeps running either way.

use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::paths::Paths;
use crate::{lifecycle, platform};

/// Ctrl-\ as a byte.
const DETACH: u8 = 0x1c;

type Writer = Arc<Mutex<Box<dyn Write + Send>>>;
type Reader = BufReader<Box<dyn std::io::Read + Send>>;

fn send(writer: &Writer, id: i64, method: &str, params: &Value) -> bool {
    let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    let mut writer = writer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    writeln!(writer, "{request}").is_ok()
}

fn lost(err: &std::io::Error) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("lost the core: {err}"))
}

/// Attach to a terminal on this machine until detached or the program ends.
pub fn run(paths: &Paths, params: Value) -> Result<(), RpcError> {
    // Make sure a core runs, then talk to it over a socket of our own.
    drop(lifecycle::connect_or_start(paths)?);
    let stream = platform::connect(&paths.socket)?;
    let writer: Writer = Arc::new(Mutex::new(Box::new(
        stream.try_clone().map_err(|e| lost(&e))?,
    )));
    let mut reader: Reader = BufReader::new(Box::new(stream));
    if let Some((method, token)) = crate::client::credentials(paths) {
        send(&writer, 0, method, &json!({ "token": token }));
        let answer = loop {
            let message = read(&mut reader)?;
            if message["id"] == 0 {
                break message;
            }
        };
        if let Some(error) = answer.get("error") {
            return Err(RpcError::from_json(error));
        }
    }
    attach(reader, writer, params)
}

/// Attach to a terminal on another machine, over that machine's own pipe
/// (`argv`, as `machine list` shows it). The pipe proves who we are there.
pub fn run_remote(argv: &[String], params: Value) -> Result<(), RpcError> {
    let (program, rest) = argv
        .split_first()
        .ok_or_else(|| RpcError::invalid_params("the machine has no command"))?;
    let mut child = std::process::Command::new(program)
        .args(rest)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("start `{program}`: {e}")))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| RpcError::internal("no stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| RpcError::internal("no stdout"))?;
    let writer: Writer = Arc::new(Mutex::new(Box::new(stdin)));
    let reader: Reader = BufReader::new(Box::new(stdout));
    let result = attach(reader, writer, params);
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// The attach itself, over any connection that has already proved who it is.
fn attach(mut reader: Reader, writer: Writer, mut params: Value) -> Result<(), RpcError> {
    let size = platform::window_size();
    if let Some((cols, rows)) = size {
        params["cols"] = cols.into();
        params["rows"] = rows.into();
    }
    send(&writer, 1, "terminal.attach", &params);
    let attach = loop {
        let message = read(&mut reader)?;
        if message["id"] == 1 {
            if let Some(error) = message.get("error") {
                return Err(RpcError::from_json(error));
            }
            break message["result"]["attach"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
        }
    };

    let raw = platform::RawMode::enter();
    spawn_keys(writer.clone(), attach.clone());
    spawn_resizes(writer, attach, size);
    let mut out = std::io::stdout();
    let reason = loop {
        let message = read(&mut reader)?;
        match message["method"].as_str() {
            Some("terminal.output") => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(message["params"]["data"].as_str().unwrap_or(""))
                    .unwrap_or_default();
                let _ = out.write_all(&bytes);
                let _ = out.flush();
            }
            Some("terminal.closed") => break message["params"].clone(),
            _ => {}
        }
    };
    drop(raw);
    match reason["reason"].as_str() {
        Some("ended") => eprintln!("\r\n[the program ended]"),
        _ => eprintln!("\r\n[detached]"),
    }
    Ok(())
}

fn read(reader: &mut Reader) -> Result<Value, RpcError> {
    let mut line = String::new();
    if reader.read_line(&mut line).map_err(|e| lost(&e))? == 0 {
        return Err(RpcError::new(
            ErrorKind::Unavailable,
            "the core closed the connection",
        ));
    }
    serde_json::from_str(&line).map_err(|err| RpcError::internal(format!("bad JSON: {err}")))
}

/// Send what is typed, until Ctrl-\ or the end of input.
fn spawn_keys(writer: Writer, attach: String) {
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 4096];
        let mut id = 1000;
        loop {
            let n = match std::io::Read::read(&mut stdin, &mut buf) {
                Ok(0) | Err(_) => 0,
                Ok(n) => n,
            };
            let typed = &buf[..n];
            let detach = typed.iter().position(|b| *b == DETACH);
            let keys = &typed[..detach.unwrap_or(n)];
            id += 1;
            if !keys.is_empty() {
                let data = base64::engine::general_purpose::STANDARD.encode(keys);
                send(
                    &writer,
                    id,
                    "terminal.input",
                    &json!({ "attach": attach, "data": data }),
                );
            }
            if n == 0 || detach.is_some() {
                send(
                    &writer,
                    id + 1,
                    "terminal.detach",
                    &json!({ "attach": attach }),
                );
                return;
            }
        }
    });
}

/// Watch this terminal's size and pass changes on.
fn spawn_resizes(writer: Writer, attach: String, mut last: Option<(u16, u16)>) {
    std::thread::spawn(move || {
        let mut id = 1_000_000;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let now = platform::window_size();
            if now != last
                && let Some((cols, rows)) = now
            {
                id += 1;
                let params = json!({ "attach": attach, "cols": cols, "rows": rows });
                if !send(&writer, id, "terminal.resize", &params) {
                    return;
                }
            }
            last = now;
        }
    });
}
