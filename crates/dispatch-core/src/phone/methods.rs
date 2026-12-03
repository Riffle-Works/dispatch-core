//! `phone.pair`, `phone.list` and `phone.revoke`: operator only, so no
//! phone can pair another or unpair one.

use std::fmt::Write as _;
use std::sync::Arc;

use kernel::methods::{MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::store::{self, Phone};
use super::{LinkStatus, Phones, seal, wire};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PairParams {
    /// What the phone lists this machine as. This machine's name when left
    /// out.
    name: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Pairing {
    /// The `dispatch-remote://pair?…` link the QR code shows. It holds a
    /// one-time code: show it only to the phone being paired.
    url: String,
    relay: String,
    relay_id: String,
    /// The core's key, as a person compares it with the phone before
    /// tapping Pair.
    fingerprint: String,
    expires_at_ms: i64,
    name: String,
    /// The QR code of `url`, for a window that draws it: one string per
    /// row, `1` for a dark module and `0` for a light one, without the quiet
    /// zone around it.
    qr: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Listed {
    #[serde(flatten)]
    phone: Phone,
    /// Whether a session of it is open now.
    connected: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct PhoneList {
    phones: Vec<Listed>,
    relay: String,
    link: LinkStatus,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RevokeParams {
    /// The phone's id, from `phone list`.
    phone: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Revoked {
    revoked: String,
}

pub fn register(table: &mut MethodTable, phones: &Arc<Phones>) {
    let p = phones.clone();
    table.add(
        method(
            "phone.pair",
            "Pair a phone: a QR code for the Dispatch app, good for ten minutes.\n\n\
             The phone reaches this core through the remote relay, end to end \
             encrypted; the relay never reads what they say. A new code replaces the \
             last one, and the first phone to use it burns it.",
            move |_ctx, params: PairParams| {
                p.refuse_when_off()?;
                let keys = p.keys()?;
                let offer = p.make_offer(kernel::now_ms());
                let name = params
                    .name
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| p.name());
                let relay_id = wire::relay_id(&keys.relay_secret);
                let url = wire::pairing_url(&wire::Offer {
                    relay: p.relay.clone(),
                    relay_id: relay_id.clone(),
                    core_key: seal::public_of(&keys.core_secret),
                    id: offer.id.clone(),
                    code: *offer.code,
                    name: name.clone(),
                });
                let qr = qr_rows(&url);
                Ok(Pairing {
                    url,
                    relay: p.relay.clone(),
                    relay_id,
                    fingerprint: wire::fingerprint(&seal::public_of(&keys.core_secret)),
                    expires_at_ms: offer.expires_ms,
                    name,
                    qr,
                })
            },
        )
        .render(render_pairing),
    );
    let p = phones.clone();
    table.add(
        method(
            "phone.list",
            "List paired phones and the link to the relay.",
            move |ctx, _: NoParams| {
                let phones = ctx.kernel.read(store::list)?;
                Ok(PhoneList {
                    phones: phones
                        .into_iter()
                        .map(|phone| Listed {
                            connected: p.connected(phone.row),
                            phone,
                        })
                        .collect(),
                    relay: p.relay.clone(),
                    link: p.status(),
                })
            },
        )
        .render(render_list),
    );
    let p = phones.clone();
    table.add(
        method(
            "phone.revoke",
            "Unpair a phone. Its open sessions end at once; it must pair again.",
            move |ctx, params: RevokeParams| {
                let row = ctx
                    .kernel
                    .write(|w| store::remove(w.conn(), &params.phone))?
                    .ok_or_else(|| {
                        RpcError::new(
                            ErrorKind::NotFound,
                            format!("no paired phone `{}`", params.phone),
                        )
                        .hint("See `dispatch-core phone list`.")
                    })?;
                p.revoke(row);
                Ok(Revoked {
                    revoked: params.phone,
                })
            },
        )
        .positional(&["phone"])
        .render(|v| format!("Unpaired {}.", v["revoked"].as_str().unwrap_or(""))),
    );
    table.add_migrations(store::MIGRATIONS);
}

fn render_pairing(v: &Value) -> String {
    let url = v["url"].as_str().unwrap_or("");
    format!(
        "{}\nScan this with the Dispatch app on your iPhone (Pair a Mac), or paste the link:\n\n{url}\n\n\
         It works once, for ten minutes, and pairs \"{}\" through {}.\n\
         Before you tap Pair, check the app shows this Mac's key: {}",
        qr(url),
        v["name"].as_str().unwrap_or(""),
        v["relay"].as_str().unwrap_or(""),
        v["fingerprint"].as_str().unwrap_or(""),
    )
}

fn render_list(v: &Value) -> String {
    let link = &v["link"];
    let mut out = format!(
        "Relay {}: {}{}\n",
        v["relay"].as_str().unwrap_or(""),
        link["state"].as_str().unwrap_or(""),
        link["error"]
            .as_str()
            .map(|e| format!(" ({e})"))
            .unwrap_or_default()
    );
    let phones = v["phones"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if phones.is_empty() {
        out.push_str("No phones paired. Pair one with `dispatch-core phone pair`.");
    }
    for p in phones {
        let _ = writeln!(
            out,
            "{}  {}{}",
            p["id"].as_str().unwrap_or(""),
            p["name"].as_str().unwrap_or(""),
            if p["connected"] == true {
                "  (connected)"
            } else {
                ""
            }
        );
    }
    out.trim_end().to_owned()
}

/// A QR code for `text` in half-block characters, drawn black on white
/// whatever the terminal's colours, so phone cameras read it either way.
/// The QR code of `text` as rows of `1` (dark) and `0` (light).
pub fn qr_rows(text: &str) -> Vec<String> {
    let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else {
        return Vec::new();
    };
    let width = code.width();
    code.to_colors()
        .chunks(width)
        .map(|row| {
            row.iter()
                .map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' })
                .collect()
        })
        .collect()
}

pub fn qr(text: &str) -> String {
    const QUIET: usize = 2;
    let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else {
        return String::new();
    };
    let width = code.width();
    let colors = code.to_colors();
    let dark = |x: usize, y: usize| {
        x >= QUIET
            && y >= QUIET
            && x - QUIET < width
            && y - QUIET < width
            && colors[(y - QUIET) * width + x - QUIET] == qrcode::Color::Dark
    };
    let side = width + 2 * QUIET;
    let mut out = String::new();
    for y in (0..side).step_by(2) {
        out.push_str("\x1b[30;47m");
        for x in 0..side {
            out.push(match (dark(x, y), dark(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push_str("\x1b[0m\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_rows_are_a_square_of_modules() {
        let rows = qr_rows("dispatch-remote://pair?v=2");
        assert!(rows.len() >= 21);
        assert!(rows.iter().all(|r| r.len() == rows.len()));
        assert!(rows.iter().all(|r| r.chars().all(|c| c == '0' || c == '1')));
        // A finder pattern's dark corner.
        assert!(rows[0].starts_with("1111111"));
    }

    #[test]
    fn a_qr_code_is_square_rows_of_half_blocks() {
        let code = qr("dispatch-remote://pair?v=2");
        let rows: Vec<&str> = code.lines().collect();
        assert!(rows.len() > 10);
        assert!(
            rows.iter()
                .all(|r| r.starts_with("\x1b[30;47m") && r.ends_with("\x1b[0m"))
        );
        assert!(code.contains('█'));
    }
}
