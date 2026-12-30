//! Filing what Slack sends, off the socket's thread: each post becomes a
//! task, one that could not be filed is tried again, and what was posted
//! while this core was away (its machine asleep or off) is read from the
//! channel's history once it is back. Slack itself sends an event again for
//! only a few minutes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use integrate::http::Http;
use kernel::Kernel;
use kernel::rpc::RpcError;

use super::config::Config;
use super::intake::{self, Posted, after};
use super::made;
use super::rest::{Failed, Rest};
use super::take;
use crate::methods::task::board::Board;

/// How often what could not be done is tried again.
const RETRY: Duration = Duration::from_mins(1);

/// What the socket hands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// Connected: anything since the last message handled was missed.
    Connected,
    Post(Posted),
}

/// Files posts for one connection's settings.
pub struct Desk<'a, H> {
    pub kernel: &'a Kernel,
    pub board: &'a Board,
    pub config: &'a Config,
    pub slack: Option<Rest<H>>,
    /// Told what is wrong, or that nothing is any more.
    pub problem: &'a dyn Fn(Option<String>),
    /// Posts that could not be filed yet.
    unfiled: Vec<Posted>,
    /// Channels whose history is still to be read.
    behind: BTreeSet<String>,
    /// The last message handled in each channel, ahead of what is recorded
    /// while an earlier one waits.
    last: BTreeMap<String, String>,
}

/// Now, as Slack writes a message's id.
fn now_ts() -> String {
    format!("{}.000000", kernel::now_ms() / 1000)
}

impl<'a, H: Http> Desk<'a, H> {
    pub fn new(
        kernel: &'a Kernel,
        board: &'a Board,
        config: &'a Config,
        slack: Option<Rest<H>>,
        problem: &'a dyn Fn(Option<String>),
    ) -> Self {
        Desk {
            kernel,
            board,
            config,
            slack,
            problem,
            unfiled: Vec::new(),
            behind: BTreeSet::new(),
            last: BTreeMap::new(),
        }
    }

    /// Until the connection's end hangs up.
    pub fn run(&mut self, heard: &Receiver<Heard>) {
        let mut tried = Instant::now();
        loop {
            match heard.recv_timeout(RETRY) {
                Ok(what) => self.hear(what),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if tried.elapsed() >= RETRY {
                self.retry();
                tried = Instant::now();
            }
        }
    }

    pub fn hear(&mut self, what: Heard) {
        match what {
            Heard::Connected => {
                self.behind.extend(self.config.channels.iter().cloned());
                self.catch_up();
            }
            Heard::Post(posted) => self.file(posted),
        }
    }

    /// Try again what could not be done.
    pub fn retry(&mut self) {
        if self.unfiled.is_empty() && self.behind.is_empty() {
            return;
        }
        for posted in std::mem::take(&mut self.unfiled) {
            self.file(posted);
        }
        self.catch_up();
        if self.unfiled.is_empty() && self.behind.is_empty() {
            (self.problem)(None);
        }
    }

    fn file(&mut self, posted: Posted) {
        if !self.config.channels.contains(&posted.channel) {
            return;
        }
        match take(self.kernel, self.board, self.config, &posted) {
            Ok(_) => self.handled(&posted.channel, &posted.ts),
            Err(e) => {
                (self.problem)(Some(format!("a message was not filed: {}", e.message)));
                self.unfiled.push(posted);
            }
        }
    }

    /// Every message of `channel` up to `ts` is handled, unless an earlier
    /// one still waits: then it is recorded once that one is done.
    fn handled(&mut self, channel: &str, ts: &str) {
        let last = self.last.entry(channel.to_owned()).or_default();
        if after(ts, last) {
            ts.clone_into(last);
        }
        let waits =
            self.behind.contains(channel) || self.unfiled.iter().any(|p| p.channel == channel);
        if !waits {
            let seen = self
                .kernel
                .write(|w| made::see(w.conn(), channel, &self.last[channel]));
            self.said(seen);
        }
    }

    fn said(&self, done: Result<(), RpcError>) {
        if let Err(e) = done {
            (self.problem)(Some(e.message));
        }
    }

    /// Read what each channel still behind missed. A channel never read
    /// before starts from now: what was posted before it was watched is not
    /// filed.
    fn catch_up(&mut self) {
        for channel in std::mem::take(&mut self.behind) {
            let from = match self.kernel.read(|conn| made::seen(conn, &channel)) {
                Ok(from) => from,
                Err(e) => {
                    self.said(Err(e));
                    self.behind.insert(channel);
                    continue;
                }
            };
            let (Some(from), Some(slack)) = (from.as_deref(), &self.slack) else {
                if from.is_none() {
                    self.handled(&channel, &now_ts());
                }
                continue;
            };
            match slack.since(&channel, from) {
                Ok(messages) => {
                    let newest = messages.iter().filter_map(|m| m["ts"].as_str()).next_back();
                    let newest = newest.map(str::to_owned);
                    for m in &messages {
                        if let Some(posted) = intake::post(&channel, m) {
                            self.file(posted);
                        }
                    }
                    if let Some(ts) = newest {
                        self.handled(&channel, &ts);
                    }
                }
                Err(failed) => {
                    (self.problem)(Some(format!(
                        "could not read what was posted while Dispatch was away: {}",
                        failed.words()
                    )));
                    // Asking again mends no refusal; the next connection asks.
                    if !matches!(failed, Failed::Refused(_)) {
                        self.behind.insert(channel);
                    }
                }
            }
        }
    }
}
