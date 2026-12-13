//! `overseer.next`: a host whose turn is over waits, its agent still
//! running, for the conversation's next turn.

use std::time::{Duration, Instant};

use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::live::{Live, Warm};
use super::role;
use super::store::{self, TalkState};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct NextParams {
    /// How long to wait for the next turn (default and most 600000).
    timeout_ms: Option<u64>,
}

/// What `overseer.next` answers: the next turn's prompt, or none when the
/// host should let its agent go.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Next {
    prompt: Option<String>,
    /// With `prompt`: the images it shows the agent, as `overseer.hello`
    /// gives them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<super::attach::Image>,
}

impl Next {
    fn none() -> Self {
        Next {
            prompt: None,
            images: Vec::new(),
        }
    }
}

/// How long a host keeps its agent running after a turn, at most.
const WARM_MS: u64 = 600_000;
/// How often a waiting host's call looks again.
const WARM_LOOK: Duration = Duration::from_millis(100);

/// Hold a host whose turn is over until the conversation's next turn is
/// handed to it (its prompt), or until it should let its agent go: the
/// conversation ended, rolled over or went to another host, or `timeout`
/// passed. Its session is bound to the conversation but holds no role
/// between turns, so this is open to sessions and checks the binding.
pub(super) fn next(live: &Live, ctx: &Ctx<'_>, p: &NextParams) -> Result<Next, RpcError> {
    let refused = || RpcError::invalid_params("only an Overseer turn's own host calls this");
    let n = ctx.caller.session_row().ok_or_else(refused)?;
    let (me, c) = ctx.kernel.read(|conn| {
        let me = role::session_id(conn, n)?.ok_or_else(refused)?;
        let id = store::conversation_of(conn, &me)?.ok_or_else(refused)?;
        Ok((me, store::find(conn, &id)?))
    })?;
    let id = c.id.clone();
    let mine = Warm {
        terminal: me.clone(),
        generation: c.generation,
        agent: c.agent.clone(),
        model: c.model.clone(),
    };
    let lock = || {
        live.warm
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if c.state == TalkState::Ended || c.session.is_some() || !mine.fits(&c) {
        return Ok(Next::none());
    }
    lock().insert(id.clone(), mine.clone());
    let deadline =
        Instant::now() + Duration::from_millis(p.timeout_ms.unwrap_or(WARM_MS).min(WARM_MS));
    loop {
        let c = ctx.kernel.read(|conn| store::find(conn, &id))?;
        if c.session.as_deref() == Some(me.as_str()) {
            let spec = ctx.kernel.read(|conn| store::spec(conn, &id))?;
            return Ok(Next {
                prompt: Some(spec.prompt),
                images: spec.images,
            });
        }
        let still = lock().get(&id) == Some(&mine);
        let over = c.state == TalkState::Ended || !mine.fits(&c) || Instant::now() >= deadline;
        // Gone from the list without being bound: a turn took it and is
        // binding it now, so look once more.
        if still && (over || c.session.is_some()) {
            lock().remove(&id);
            return Ok(Next::none());
        }
        let late = Instant::now() >= deadline + WARM_LOOK * 50;
        if !still && (late || c.session.as_deref().is_some_and(|s| s != me)) {
            return Ok(Next::none());
        }
        std::thread::sleep(WARM_LOOK);
    }
}
