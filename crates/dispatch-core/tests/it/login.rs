//! `server login`: the device-code flow against a stand-in for the
//! server's two endpoints, keeping the token in a private file.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::common::Session;

/// Each request's path and JSON body.
type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// Answer the device-code endpoints: a code, then `pending` once, then
/// `last`. Returns the server's address and every body it was sent.
fn device_endpoints(last: Value) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (s, verify) = (seen.clone(), format!("{url}/device"));
    std::thread::spawn(move || {
        let mut polls = 0;
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let path = first
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = header.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            s.lock()
                .unwrap()
                .push((path.clone(), serde_json::from_slice(&body).unwrap()));
            let answer = if path == "/api/device/code" {
                json!({ "deviceCode": "dc-1", "userCode": "WXYZ-1234",
                        "verificationUri": verify, "interval": 1, "expiresIn": 600 })
            } else {
                polls += 1;
                if polls == 1 {
                    json!({ "status": "pending" })
                } else {
                    last.clone()
                }
            };
            let text = answer.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (url, seen)
}

#[test]
fn login_keeps_the_device_token_in_a_private_file_and_never_prints_it() {
    let session = Session::new();
    let ok = json!({ "status": "ok", "token": "tok-secret-1", "device": "dev_1",
                     "team": "team_1" });
    let (url, seen) = device_endpoints(ok);
    let out = session
        .command()
        .args(["server", "login", &url, "--client", "laptop", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("{url}/device?code=WXYZ-1234")),
        "{stderr}"
    );
    let result: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(result["team"], "team_1");
    assert_eq!(result["device"], "dev_1");
    assert!(!stdout.contains("tok-secret-1") && !stderr.contains("tok-secret-1"));

    let host = url.trim_start_matches("http://").replace(':', "_");
    let file = session.dir().join(format!("keys/server-{host}.token"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "tok-secret-1");
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen[0],
        ("/api/device/code".into(), json!({ "client": "laptop" }))
    );
    assert!(
        seen[1..]
            .iter()
            .all(|(p, b)| p == "/api/device/token" && b == &json!({ "deviceCode": "dc-1" })),
        "{seen:?}"
    );
    assert!(seen.len() >= 3, "it polled until approved: {seen:?}");
}

#[test]
fn a_denied_code_writes_no_token() {
    let session = Session::new();
    let (url, _) = device_endpoints(json!({ "status": "denied" }));
    let out = session.run(&["server", "login", &url]);
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("To sign this core in, open "),
        "{stdout}"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("denied"));
    assert!(!session.dir().join("keys").exists());
}
