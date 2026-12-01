//! The built-in Discord gateway, run by the core. It is a client of the
//! core's own methods, in process: it joins a session, is given the gateway
//! name `discord`, registers the people it speaks for, posts the mail the
//! core holds for them and replies with their answers. Fencing, deadlines,
//! the wake policy and the loop breaker apply as to any gateway.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use integrate::http::Network;
use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::bridge::{self, Carry, GATEWAY, Mail, Said, Tracked};
use super::config::{self, Config, Posts};
use super::connection::{self, Up};
use super::protocol::{self, Posted};
use super::rest::{self, Rest};
use crate::team::store::Secrets;

/// The session key the gateway joins under: the same session every start.
const KEY: &str = "builtin-discord";

/// How long one held read of the gateway's mail lasts.
const HOLD_MS: u64 = 20_000;

/// The emoji that tells a writer their answer reached Dispatch.
const CARRIED: &str = "📨";

pub struct Discord {
    secrets: Arc<Secrets>,
    posts: Arc<Posts>,
    sessions: Arc<sessions::Sessions>,
    kernel: OnceLock<Weak<Kernel>>,
    live: Mutex<Option<Live>>,
}

/// A running gateway: how to stop it.
struct Live {
    stop: Arc<AtomicBool>,
    stop_ws: tokio::sync::watch::Sender<bool>,
}

impl Live {
    fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.stop_ws.send(true);
    }
}

/// The parts every loop shares.
struct Parts {
    kernel: Arc<Kernel>,
    me: Caller,
    config: Config,
    posts: Arc<Posts>,
    stop: Arc<AtomicBool>,
}

impl Parts {
    fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel.call(self.me, method, params)
    }

    fn rest(&self) -> Rest<Network> {
        Rest {
            http: Network::default(),
            base: rest::api_base(),
            token: self.config.token.clone(),
        }
    }

    fn report(&self, up: &Up) {
        let (state, detail) = match up {
            Up::Connecting => ("connecting", None),
            Up::Connected => ("connected", None),
            Up::Trouble(why) | Up::Stopped(why) => ("trouble", Some(why.as_str())),
        };
        let _ = self.call(
            "gateway.report",
            json!({ "gateway": GATEWAY, "state": state, "detail": detail }),
        );
    }
}

impl std::fmt::Debug for Discord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Discord").finish_non_exhaustive()
    }
}

impl Discord {
    pub fn new(
        secrets: Arc<Secrets>,
        posts_file: std::path::PathBuf,
        sessions: Arc<sessions::Sessions>,
    ) -> Self {
        Discord {
            secrets,
            posts: Arc::new(Posts::open(posts_file)),
            sessions,
            kernel: OnceLock::new(),
            live: Mutex::new(None),
        }
    }

    pub fn secrets(&self) -> &Secrets {
        &self.secrets
    }

    fn live(&self) -> std::sync::MutexGuard<'_, Option<Live>> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Remember the kernel and start the gateway if it is set up.
    pub fn start(&self, kernel: &Arc<Kernel>) -> Result<bool, RpcError> {
        let _ = self.kernel.set(Arc::downgrade(kernel));
        self.restart()
    }

    pub fn stop(&self) {
        if let Some(live) = self.live().take() {
            live.stop();
        }
    }

    /// Stop the gateway if it runs, and start it again from its settings.
    /// Whether it is set up.
    pub fn restart(&self) -> Result<bool, RpcError> {
        self.stop();
        let Some(config) = config::read(&self.secrets)? else {
            return Ok(false);
        };
        let kernel = self
            .kernel
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "the core is not running"))?;
        let me = self.join(&kernel, &config)?;
        let (stop_ws, watch) = tokio::sync::watch::channel(false);
        let parts = Arc::new(Parts {
            kernel,
            me,
            config,
            posts: self.posts.clone(),
            stop: Arc::new(AtomicBool::new(false)),
        });
        let (tx, rx) = mpsc::channel::<Posted>();
        let up = parts.clone();
        let token = parts.config.token.clone();
        tokio::runtime::Handle::current().spawn(connection::run(
            token,
            tx,
            move |state| up.report(&state),
            watch,
        ));
        let out = parts.clone();
        std::thread::spawn(move || outbound(&out));
        let inb = parts.clone();
        std::thread::spawn(move || inbound(&inb, &rx));
        *self.live() = Some(Live {
            stop: parts.stop.clone(),
            stop_ws,
        });
        Ok(true)
    }

    /// Join as the gateway's session, take the name `discord` (from a
    /// gateway that held it before, too: the operator set this one up) and
    /// say who it speaks for.
    fn join(&self, kernel: &Arc<Kernel>, config: &Config) -> Result<Caller, RpcError> {
        let operator = Caller::new(Transport::InProcess);
        let joined = kernel.call(
            operator,
            "session.join",
            json!({ "client": "discord", "key": KEY }),
        )?;
        let token = joined["token"].as_str().unwrap_or_default().to_owned();
        let id = joined["session"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let (n, _) = kernel.read(|c| self.sessions.authenticate(c, &token))?;
        let held = kernel.read(|c| messages::gateway::held_by(c, GATEWAY))?;
        if held.as_deref().is_some_and(|h| h != id) {
            kernel.call(operator, "gateway.remove", json!({ "gateway": GATEWAY }))?;
        }
        kernel.call(
            operator,
            "gateway.grant",
            json!({ "gateway": GATEWAY, "session": id }),
        )?;
        let me = Caller::session(Transport::InProcess, n);
        let names: Vec<Value> = config
            .people
            .iter()
            .map(|p| json!({ "name": p.name, "label": p.label }))
            .collect();
        kernel.call(
            me,
            "gateway.register",
            json!({ "gateway": GATEWAY, "names": names }),
        )?;
        Ok(me)
    }
}

/// Post the mail the core holds, oldest first; mark each read once its post
/// exists. A failed post leaves the mail unread for the next pass.
fn outbound(parts: &Parts) {
    let rest = parts.rest();
    while !parts.stop.load(Ordering::SeqCst) {
        let Ok(inbox) = parts.call("message.inbox", json!({ "waitMs": HOLD_MS })) else {
            std::thread::sleep(Duration::from_secs(5));
            continue;
        };
        if parts.stop.load(Ordering::SeqCst) {
            return;
        }
        let mut items: Vec<Value> = inbox["items"].as_array().cloned().unwrap_or_default();
        items.reverse();
        for item in items {
            let Ok(mail) = serde_json::from_value::<Mail>(item["message"].clone()) else {
                continue;
            };
            if let Err(why) = carry_out(parts, &rest, &mail) {
                parts.report(&Up::Trouble(why));
                std::thread::sleep(Duration::from_secs(10));
                break;
            }
            let _ = parts.call("message.markRead", json!({ "message": mail.id }));
        }
    }
}

fn carry_out(parts: &Parts, rest: &Rest<Network>, mail: &Mail) -> Result<(), String> {
    let Some(post) = bridge::outgoing(mail, &parts.config.people) else {
        return Ok(());
    };
    if parts.posts.posted(&mail.id) {
        return Ok(());
    }
    let mut ids = Vec::new();
    for chunk in &post.chunks {
        ids.push(rest.post(&parts.config.channel, chunk, &post.mention)?);
    }
    parts.posts.track(
        &ids,
        &Tracked {
            message: mail.id.clone(),
            from: mail.from.clone(),
            choices: mail.choices.clone().unwrap_or_default(),
            for_ids: post.mention.clone(),
        },
    );
    Ok(())
}

/// Carry each answer people give in Discord to the core.
fn inbound(parts: &Parts, rx: &mpsc::Receiver<Posted>) {
    let rest = parts.rest();
    while !parts.stop.load(Ordering::SeqCst) {
        let Ok(posted) = rx.recv_timeout(Duration::from_secs(1)) else {
            continue;
        };
        if posted.bot || posted.author == parts.config.bot {
            continue;
        }
        // Only in its own channel, or in a thread started on one of its posts.
        let here = posted.channel == parts.config.channel
            || parts.posts.tracked(&posted.channel).is_some();
        if !here {
            continue;
        }
        let Some(post) = protocol::answers(&posted, |id| parts.posts.tracked(id).is_some()) else {
            continue;
        };
        let Some(tracked) = parts.posts.tracked(&post) else {
            continue;
        };
        let said = Said {
            author: posted.author.clone(),
            text: posted.text.clone(),
        };
        let carried = match bridge::reply(&said, &tracked, &parts.config.people) {
            None => continue,
            Some(Carry::Aside(aside)) => parts.call("message.send", aside).is_ok(),
            Some(Carry::Answer(reply)) => match parts.call("message.reply", reply.clone()) {
                Ok(_) => true,
                // A question takes one answer: later words join its thread.
                Err(e) if matches!(e.kind, ErrorKind::InvalidParams | ErrorKind::Conflict) => parts
                    .call("message.send", bridge::follow_up(&reply, &tracked))
                    .is_ok(),
                Err(_) => false,
            },
        };
        if carried {
            let _ = rest.react(&posted.channel, &posted.id, CARRIED);
        }
    }
}
