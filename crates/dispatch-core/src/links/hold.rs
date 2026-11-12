//! A team a server refused: why, and when to try it again. A refusal holds
//! back only that team's projects; the link and every other team on it go
//! on, so no single team (and no single `forbidden` answer) can cut it.

use std::time::Duration;

use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

/// How long a refused device waits before its team is tried again.
const REFUSED_WAIT: Duration = Duration::from_secs(3600);

/// The first wait for a paused team; it doubles up to [`PAUSED_MAX`].
const PAUSED_FIRST: Duration = Duration::from_secs(5);
const PAUSED_MAX: Duration = Duration::from_secs(600);

/// A team held back on a server, as `machine list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamHold {
    pub team: String,
    /// `paused` (the team's hosted service waits for payment) or `refused`
    /// (the server will not take this device's changes for it).
    pub state: String,
    /// Why, as the server's answers say.
    pub why: String,
    /// When its projects are tried again, in milliseconds since the epoch.
    pub retry_at_ms: i64,
    /// Refusals in a row.
    pub tries: u32,
}

/// Decide how to hold `team` after a `forbidden` sync, from the team's
/// `server.standing` and the hold it had before, at `now_ms`.
pub fn hold(
    team: &str,
    error: &RpcError,
    standing: &Value,
    before: Option<&TeamHold>,
    now_ms: i64,
) -> TeamHold {
    let tries = before.map_or(0, |h| h.tries.saturating_add(1));
    let (state, why, wait) = if standing["state"] == "paused" {
        let why = standing["why"].as_str().unwrap_or("unpaid");
        let wait = PAUSED_FIRST
            .saturating_mul(1 << tries.min(10))
            .min(PAUSED_MAX);
        (
            "paused",
            format!(
                "the team's hosted service is paused ({why}); nothing was deleted. An admin \
                 can pay on the team's page"
            ),
            wait,
        )
    } else {
        (
            "refused",
            format!(
                "the server refused this device ({}); its changes to this team wait. If it \
                 was removed from the team, ask a member to invite it again",
                error.message
            ),
            REFUSED_WAIT,
        )
    };
    TeamHold {
        team: team.to_owned(),
        state: state.to_owned(),
        why,
        retry_at_ms: now_ms.saturating_add(i64::try_from(wait.as_millis()).unwrap_or(i64::MAX)),
        tries,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn err() -> RpcError {
        RpcError::new(
            kernel::rpc::ErrorKind::Forbidden,
            "that device is not on the team's device list",
        )
    }

    #[test]
    fn a_paused_team_is_tried_again_soon_and_less_often_each_time() {
        let paused = json!({ "state": "paused", "members": 3, "seats": 2,
                             "why": "a payment failed" });
        let first = hold("tm-a", &err(), &paused, None, 0);
        assert_eq!(first.state, "paused");
        assert!(first.why.contains("a payment failed"), "{}", first.why);
        assert_eq!(first.retry_at_ms, 5_000);
        let second = hold("tm-a", &err(), &paused, Some(&first), 0);
        assert_eq!((second.tries, second.retry_at_ms), (1, 10_000));
        let mut last = second;
        for _ in 0..20 {
            last = hold("tm-a", &err(), &paused, Some(&last), 0);
        }
        assert_eq!(last.retry_at_ms, 600_000, "never longer than ten minutes");
    }

    #[test]
    fn a_refused_device_is_tried_again_hourly_not_every_second() {
        for standing in [
            json!({ "state": "ok" }),
            json!({ "state": "selfHosted" }),
            json!(null),
        ] {
            let h = hold("tm-a", &err(), &standing, None, 1_000);
            assert_eq!(h.state, "refused");
            assert!(h.why.contains("not on the team's device list"), "{}", h.why);
            assert_eq!(h.retry_at_ms, 1_000 + 3_600_000);
        }
    }
}
