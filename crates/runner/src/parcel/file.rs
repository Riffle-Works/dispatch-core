//! A parcel as bytes: one line that says what it is, one line of JSON, then
//! each part's bytes in turn.

use std::collections::BTreeMap;

use kernel::rpc::RpcError;
use serde::{Deserialize, Serialize};

use super::{FORMAT, Manifest};

const MAGIC: &str = "dispatch-run";

/// The git bundle's part. Every other is a file of the conversation.
pub const BUNDLE: &str = "git";
/// The conversation itself.
pub const TALK: &str = "talk";
/// What the conversation's own files' names start with.
pub const BESIDE: &str = "talk/";

#[derive(Serialize, Deserialize)]
struct Head {
    manifest: Manifest,
    parts: Vec<(String, u64)>,
}

fn broken(why: &str) -> RpcError {
    RpcError::invalid_params(format!("this is not a whole run file: {why}"))
}

pub fn write(manifest: &Manifest, parts: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, RpcError> {
    let head = Head {
        manifest: manifest.clone(),
        parts: parts
            .iter()
            .map(|(n, b)| (n.clone(), b.len() as u64))
            .collect(),
    };
    let head = serde_json::to_string(&head).map_err(|e| RpcError::internal(e.to_string()))?;
    let mut out = format!("{MAGIC} {FORMAT}\n{head}\n").into_bytes();
    for bytes in parts.values() {
        out.extend_from_slice(bytes);
    }
    Ok(out)
}

pub fn read(bytes: &[u8]) -> Result<(Manifest, BTreeMap<String, Vec<u8>>), RpcError> {
    let mut lines = bytes.splitn(3, |b| *b == b'\n');
    let first = String::from_utf8_lossy(lines.next().unwrap_or_default()).into_owned();
    let format = first
        .strip_prefix(MAGIC)
        .and_then(|v| v.trim().parse::<u32>().ok())
        .ok_or_else(|| broken("it does not start as one"))?;
    if format > FORMAT {
        return Err(
            RpcError::conflict("a newer Dispatch made this file").hint("Update Dispatch here.")
        );
    }
    let head: Head = serde_json::from_slice(lines.next().unwrap_or_default())
        .map_err(|e| broken(&e.to_string()))?;
    let mut rest = lines.next().unwrap_or_default();
    let mut parts = BTreeMap::new();
    for (name, len) in head.parts {
        let len = usize::try_from(len).unwrap_or(usize::MAX);
        if len > rest.len() {
            return Err(broken("its end is missing"));
        }
        let (part, after) = rest.split_at(len);
        parts.insert(name, part.to_vec());
        rest = after;
    }
    if !rest.is_empty() {
        return Err(broken("there is more than it says"));
    }
    Ok((head.manifest, parts))
}
