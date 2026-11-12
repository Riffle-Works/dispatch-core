//! One attached viewer's queue, and the rule that keeps a slow viewer from
//! holding anyone up: output waits for it up to a limit, and past the limit
//! it is dropped and the viewer is sent a fresh repaint instead.
//!
//! Deciding code only: no sockets. The stream task in `attach` drains it.

/// What a viewer is sent next.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// Raw program output.
    Output(Vec<u8>),
    /// The viewer fell too far behind: send the current screen instead.
    Repaint,
    /// The stream is over.
    Closed(Close),
    /// Nothing to send now.
    Wait,
}

/// Why a stream ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Close {
    Detached,
    /// The program ended, with its exit code when it exited.
    Ended(Option<u32>),
}

/// One viewer's queue.
#[derive(Debug)]
pub struct Queue {
    pending: Vec<u8>,
    repaint: bool,
    closed: Option<Close>,
    /// Bytes this viewer may still be sent, when it asked for flow control.
    credit: Option<u64>,
    /// The most output held before it is replaced by a repaint.
    backlog: usize,
}

impl Queue {
    /// A queue whose first message is `first_paint`. `window` turns on flow
    /// control with that much credit.
    pub fn new(first_paint: Vec<u8>, window: Option<u64>, backlog: usize) -> Queue {
        Queue {
            pending: first_paint,
            repaint: false,
            closed: None,
            credit: window,
            backlog,
        }
    }

    /// Program output arrived.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.repaint || self.closed.is_some() {
            return;
        }
        if self.pending.len() + bytes.len() > self.backlog {
            self.pending.clear();
            self.repaint = true;
        } else {
            self.pending.extend_from_slice(bytes);
        }
    }

    pub fn close(&mut self, why: Close) {
        if self.closed.is_none() {
            self.closed = Some(why);
        }
    }

    /// The viewer consumed `bytes` more.
    pub fn credit(&mut self, bytes: u64) {
        if let Some(credit) = &mut self.credit {
            *credit = credit.saturating_add(bytes);
        }
    }

    /// Bytes this viewer may be sent now.
    fn allowed(&self) -> usize {
        self.credit
            .map_or(usize::MAX, |c| usize::try_from(c).unwrap_or(usize::MAX))
    }

    /// What to send next. A repaint is reported once credit allows it; the
    /// caller then takes the screen's paint and calls [`Queue::repainted`]
    /// under the same screen lock.
    pub fn next(&mut self) -> Next {
        if self.repaint {
            return if self.allowed() > 0 {
                Next::Repaint
            } else {
                Next::Wait
            };
        }
        if !self.pending.is_empty() {
            let take = self.pending.len().min(self.allowed());
            if take == 0 {
                return Next::Wait;
            }
            let rest = self.pending.split_off(take);
            let out = std::mem::replace(&mut self.pending, rest);
            self.spend(out.len());
            return Next::Output(out);
        }
        match &self.closed {
            Some(why) => Next::Closed(why.clone()),
            None => Next::Wait,
        }
    }

    /// A repaint of `len` bytes is being sent: it replaces everything held.
    pub fn repainted(&mut self, len: usize) {
        self.repaint = false;
        self.pending.clear();
        self.spend(len);
    }

    fn spend(&mut self, len: usize) {
        if let Some(credit) = &mut self.credit {
            *credit = credit.saturating_sub(u64::try_from(len).unwrap_or(u64::MAX));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_waits_for_a_viewer_up_to_the_backlog_then_becomes_a_repaint() {
        let mut q = Queue::new(b"paint".to_vec(), None, 10);
        assert_eq!(q.next(), Next::Output(b"paint".to_vec()));
        q.push(b"12345");
        q.push(b"67890");
        assert_eq!(q.next(), Next::Output(b"1234567890".to_vec()));
        q.push(b"123456");
        q.push(b"789012");
        q.push(b"more is ignored until the repaint");
        assert_eq!(q.next(), Next::Repaint);
        q.repainted(100);
        assert_eq!(q.next(), Next::Wait);
        q.push(b"after");
        assert_eq!(q.next(), Next::Output(b"after".to_vec()));
    }

    #[test]
    fn a_window_holds_output_until_credit_arrives() {
        let mut q = Queue::new(b"pp".to_vec(), Some(4), 100);
        q.push(b"abcdef");
        assert_eq!(q.next(), Next::Output(b"ppab".to_vec()));
        assert_eq!(q.next(), Next::Wait);
        q.credit(3);
        assert_eq!(q.next(), Next::Output(b"cde".to_vec()));
        q.credit(10);
        assert_eq!(q.next(), Next::Output(b"f".to_vec()));
    }

    #[test]
    fn a_close_is_sent_after_what_is_pending() {
        let mut q = Queue::new(Vec::new(), None, 100);
        q.push(b"last words");
        q.close(Close::Ended(Some(0)));
        assert_eq!(q.next(), Next::Output(b"last words".to_vec()));
        assert_eq!(q.next(), Next::Closed(Close::Ended(Some(0))));
    }
}
