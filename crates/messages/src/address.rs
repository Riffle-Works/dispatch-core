//! Addresses, as in today's Dispatch (`packages/protocol/src/address.ts`):
//! `agent:<operator>/<name>`, `human:<handle>`, `channel:<name>`, `run:<id>`;
//! and `ext:<gateway>/<name>` for someone a gateway speaks for.

use kernel::rpc::RpcError;

/// The core itself, as the sender of notices. It never receives mail.
pub const SYSTEM: &str = "agent:dispatch";

const MAX_ADDRESS_BYTES: usize = 256;
const MAX_SEGMENT_BYTES: usize = 64;

/// A parsed address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Agent {
        operator: String,
        name: String,
    },
    Human {
        handle: String,
    },
    Channel {
        name: String,
    },
    Run {
        id: String,
    },
    /// Someone outside any core, reached through a gateway's session.
    Ext {
        gateway: String,
        name: String,
    },
}

pub(crate) fn handle_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_SEGMENT_BYTES
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn channel_ok(s: &str) -> bool {
    !s.is_empty() && s.split('/').all(handle_ok)
}

fn run_ok(s: &str) -> bool {
    s.strip_prefix("r-").is_some_and(|hex| {
        (6..=12).contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit())
    })
}

/// Parse one address. `field` names the input in the error.
pub fn parse(raw: &str, field: &str) -> Result<Address, RpcError> {
    let bad = |why: &str| {
        RpcError::invalid_params(format!("{field}: invalid address `{raw}`: {why}")).hint(
            "Addresses look like agent:<operator>/<name>, human:<handle>, channel:<name>, \
                 run:<id> or ext:<gateway>/<name>.",
        )
    };
    if raw.len() > MAX_ADDRESS_BYTES {
        return Err(bad("too long"));
    }
    let Some((scheme, rest)) = raw.split_once(':') else {
        return Err(bad("expected <kind>:<id>"));
    };
    match scheme {
        "agent" => {
            let (operator, name) = rest
                .split_once('/')
                .ok_or_else(|| bad("expected agent:<operator>/<name>"))?;
            if handle_ok(operator) && handle_ok(name) {
                Ok(Address::Agent {
                    operator: operator.into(),
                    name: name.into(),
                })
            } else {
                Err(bad("not an agent"))
            }
        }
        "human" if handle_ok(rest) => Ok(Address::Human {
            handle: rest.into(),
        }),
        "channel" if channel_ok(rest) => Ok(Address::Channel { name: rest.into() }),
        "run" if run_ok(rest) => Ok(Address::Run { id: rest.into() }),
        "ext" => {
            let (gateway, name) = rest
                .split_once('/')
                .ok_or_else(|| bad("expected ext:<gateway>/<name>"))?;
            if handle_ok(gateway) && handle_ok(name) {
                Ok(Address::Ext {
                    gateway: gateway.into(),
                    name: name.into(),
                })
            } else {
                Err(bad("not a gateway's name"))
            }
        }
        "human" | "channel" | "run" => Err(bad("malformed")),
        _ => Err(bad("unknown kind")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todays_addresses_parse() {
        assert_eq!(
            parse("agent:wyat/claude-code-7f3a2c", "to").unwrap(),
            Address::Agent {
                operator: "wyat".into(),
                name: "claude-code-7f3a2c".into()
            }
        );
        assert!(matches!(
            parse("human:wyat", "to"),
            Ok(Address::Human { .. })
        ));
        assert!(matches!(
            parse("channel:team/backend", "to"),
            Ok(Address::Channel { .. })
        ));
        assert!(matches!(
            parse("run:r-abc123", "to"),
            Ok(Address::Run { .. })
        ));
        assert_eq!(
            parse("ext:discord/hadi", "to").unwrap(),
            Address::Ext {
                gateway: "discord".into(),
                name: "hadi".into()
            }
        );
        for bad in [
            "ext:discord",
            "ext:Discord/hadi",
            "ext:discord/a/b",
            "agent:x",
            "human:",
            "channel:Bad",
            "run:r-zz",
            "mail:x",
            "nope",
        ] {
            assert!(parse(bad, "to").is_err(), "{bad}");
        }
    }
}
