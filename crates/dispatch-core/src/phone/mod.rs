//! The phone link: a paired phone reaches this core's API through the
//! remote relay, end to end encrypted, with no VPN, no open port and no
//! Dispatch token on the phone. See `docs/plans/2026-12-01-phone-link.md`.
//!
//! The core dials the relay (`link`), the relay hands it each phone that
//! asks for its relay id, and each phone session runs the sealed handshake
//! (`seal`) and then carries JSON-RPC to a kernel connection whose caller is
//! that phone's tier. Pairing is a short-lived offer shown as a QR code.

mod link;
pub mod methods;
mod seal;
pub mod store;
mod wire;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Serialize;
use tokio::sync::{Notify, broadcast};
use zeroize::Zeroizing;

use store::{LinkKeys, Offer};

/// The relay a core dials unless `DISPATCH_REMOTE_RELAY` names another.
pub const DEFAULT_RELAY: &str = "wss://remote.dispatch.foo";

/// Where the link to the relay stands.
#[derive(Debug, Clone, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LinkStatus {
    /// `off` (`DISPATCH_REMOTE=off`), `idle` (no phone paired and no code
    /// live, so nothing dials), `connecting`, `connected` or `error`.
    pub state: String,
    /// What the relay knows this core as, once it said so.
    pub relay_id: Option<String>,
    /// The last failure, while `error`.
    pub error: Option<String>,
}

/// A phone session that has paired but not yet proved it holds the code.
#[derive(Debug, Clone)]
struct Pending {
    offer: String,
    key: seal::Key,
    name: String,
    device: String,
}

/// The phone link's state, shared by its methods and the link task.
#[derive(Debug)]
pub struct Phones {
    dir: PathBuf,
    relay: String,
    enabled: bool,
    /// What phones list this machine as; asked of the system on first use.
    name: OnceLock<String>,
    keys: Mutex<Option<LinkKeys>>,
    offer: Mutex<Option<Offer>>,
    /// Woken when something may change whether the link should run.
    changed: Notify,
    /// Rows of phones just revoked, so their live sessions end at once.
    revoked: broadcast::Sender<i64>,
    status: Mutex<LinkStatus>,
    /// Live sessions: relay session id to phone row.
    live: Mutex<BTreeMap<String, i64>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Phones {
    /// The phone link of the core whose private state is `dir`, configured
    /// from `DISPATCH_REMOTE` and `DISPATCH_REMOTE_RELAY`.
    pub fn new(dir: PathBuf) -> Arc<Phones> {
        let enabled = !matches!(std::env::var("DISPATCH_REMOTE").as_deref(), Ok("off"));
        let relay = std::env::var("DISPATCH_REMOTE_RELAY")
            .ok()
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| DEFAULT_RELAY.into());
        Arc::new(Phones {
            dir,
            relay,
            enabled,
            name: OnceLock::new(),
            keys: Mutex::new(None),
            offer: Mutex::new(None),
            changed: Notify::new(),
            revoked: broadcast::channel(16).0,
            status: Mutex::new(LinkStatus {
                state: if enabled { "idle" } else { "off" }.into(),
                relay_id: None,
                error: None,
            }),
            live: Mutex::new(BTreeMap::new()),
        })
    }

    /// Start dialing the relay whenever a phone could use it.
    pub fn start(self: &Arc<Self>, kernel: &Arc<Kernel>) {
        if self.enabled {
            tokio::spawn(link::run(kernel.clone(), self.clone()));
        }
    }

    /// What phones list this machine as.
    fn name(&self) -> String {
        self.name
            .get_or_init(crate::platform::machine_name)
            .clone()
    }

    fn keys(&self) -> Result<LinkKeys, RpcError> {
        let mut slot = lock(&self.keys);
        if let Some(keys) = slot.as_ref() {
            return Ok(keys.clone());
        }
        let keys = store::load_or_make_keys(&self.dir)?;
        *slot = Some(keys.clone());
        Ok(keys)
    }

    fn refuse_when_off(&self) -> Result<(), RpcError> {
        if self.enabled {
            Ok(())
        } else {
            Err(
                RpcError::new(ErrorKind::Unavailable, "the phone link is off")
                    .hint("Unset DISPATCH_REMOTE=off and restart the core."),
            )
        }
    }

    /// A new pairing offer, replacing any other.
    fn make_offer(&self, now_ms: i64) -> Offer {
        let offer = Offer {
            id: kernel::random_hex(8),
            code: Zeroizing::new(store::random_key()),
            expires_ms: now_ms + store::OFFER_MS,
        };
        *lock(&self.offer) = Some(offer.clone());
        self.changed.notify_one();
        offer
    }

    fn offer_code(&self, id: &str, now_ms: i64) -> Option<seal::Key> {
        lock(&self.offer).as_ref()?.code_for(id, now_ms)
    }

    fn offer_live(&self, now_ms: i64) -> bool {
        lock(&self.offer)
            .as_ref()
            .is_some_and(|o| now_ms < o.expires_ms)
    }

    /// Burns the offer and records the phone, once it proved it holds the
    /// code. `None` when the offer is gone: used, replaced or expired.
    fn complete(&self, kernel: &Kernel, p: &Pending) -> Option<store::Phone> {
        let now = kernel::now_ms();
        {
            let mut offer = lock(&self.offer);
            offer.as_ref()?.code_for(&p.offer, now)?;
            *offer = None;
        }
        let (phone, replaced) = kernel
            .write(|w| store::add(w.conn(), &p.device, &p.name, &p.key, now))
            .ok()?;
        if let Some(old) = replaced {
            self.revoke(old);
        }
        self.changed.notify_one();
        Some(phone)
    }

    /// Whether the link should be up: on, and a phone is paired or a code
    /// is live.
    fn wanted(&self, kernel: &Kernel) -> bool {
        self.enabled
            && (self.offer_live(kernel::now_ms())
                || kernel
                    .read(store::list)
                    .is_ok_and(|phones| !phones.is_empty()))
    }

    fn set_status(&self, state: &str, relay_id: Option<String>, error: Option<String>) {
        *lock(&self.status) = LinkStatus {
            state: state.into(),
            relay_id,
            error,
        };
    }

    fn status(&self) -> LinkStatus {
        lock(&self.status).clone()
    }

    fn session_started(&self, sid: &str, row: i64) {
        lock(&self.live).insert(sid.to_owned(), row);
    }

    fn session_ended(&self, sid: &str) {
        lock(&self.live).remove(sid);
    }

    fn connected(&self, row: i64) -> bool {
        lock(&self.live).values().any(|r| *r == row)
    }

    /// Ends every live session of a phone that was just unpaired.
    fn revoke(&self, row: i64) {
        let _ = self.revoked.send(row);
        self.changed.notify_one();
    }
}
