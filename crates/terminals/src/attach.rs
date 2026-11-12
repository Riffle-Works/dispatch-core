//! Attaching: a viewer gets the current screen, then the program's raw
//! output, as notifications on its own connection; it sends keys, sizes and
//! focus back as calls. Each viewer has its own queue (`viewer`), so a
//! stalled viewer gets a repaint later and never holds up the program or
//! the other viewers.

use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine as _;
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;
use tokio::sync::{Notify, mpsc};

use crate::frame::Size;
use crate::runtime::{Live, Terminals};
use crate::viewer::{Close, Next, Queue};

/// Output held for a viewer before it gets a repaint instead.
pub const DEFAULT_BACKLOG: usize = 4 << 20;

/// One attached viewer.
#[derive(Debug)]
pub struct Viewer {
    pub id: String,
    pub terminal: String,
    /// Watches only: never types, resizes or reports focus.
    pub observe: bool,
    size: Mutex<Option<Size>>,
    queue: Mutex<Queue>,
    notify: Notify,
}

impl Viewer {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Program output arrived. Called with the screen locked, after the
    /// screen took the same bytes.
    pub fn push(&self, bytes: &[u8]) {
        self.queue().push(bytes);
        self.notify.notify_one();
    }

    pub fn close(&self, why: Close) {
        self.queue().close(why);
        self.notify.notify_one();
    }
}

/// What `terminal.attach` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Attached {
    /// This attachment's id, for `terminal.input`, `resize`, `focus`,
    /// `credit` and `detach`. Notifications carry it as `attach`.
    pub attach: String,
    /// The terminal's id.
    pub terminal: String,
    /// The terminal's size now.
    pub cols: u16,
    pub rows: u16,
}

/// How a viewer wants to be attached.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub size: Option<Size>,
    pub observe: bool,
    pub window: Option<u64>,
    pub backlog: usize,
}

fn random_id() -> String {
    format!("a-{}", kernel::random_hex(8))
}

fn not_attached(id: &str) -> RpcError {
    RpcError::not_found(format!("no attachment `{id}`"))
        .hint("Attachments end with their connection; attach again.")
}

impl Terminals {
    /// Attach a viewer to a live terminal. The returned task streams to the
    /// viewer's connection once the answer has been sent.
    pub fn attach(
        self: &Arc<Self>,
        key: &str,
        kernel: &kernel::Kernel,
        options: Options,
    ) -> Result<(Attached, kernel::events::StreamTask), RpcError> {
        let t = kernel.read(|c| crate::store::find(c, key))?;
        let live = self.get_live(&t.id).ok_or_else(|| {
            RpcError::new(
                ErrorKind::Conflict,
                format!("terminal `{}` is not running", t.id),
            )
            .hint("Read it instead: `dispatch-core terminal read`.")
        })?;
        if let Some(size) = options.size.filter(|_| !options.observe) {
            resize(&live, size);
        }
        let viewer = {
            let screen = live.screen();
            let viewer = Arc::new(Viewer {
                id: random_id(),
                terminal: t.id.clone(),
                observe: options.observe,
                size: Mutex::new(options.size),
                queue: Mutex::new(Queue::new(screen.paint(), options.window, options.backlog)),
                notify: Notify::new(),
            });
            live.viewers().push(viewer.clone());
            viewer
        };
        let (cols, rows) = live.screen().size();
        self.attachments().insert(viewer.id.clone(), viewer.clone());
        let attached = Attached {
            attach: viewer.id.clone(),
            terminal: t.id,
            cols,
            rows,
        };
        let terminals = self.clone();
        let task: kernel::events::StreamTask =
            Box::new(move |out| Box::pin(stream(terminals, live, viewer, out)));
        Ok((attached, task))
    }

    fn viewer(&self, id: &str) -> Result<(Arc<Viewer>, Arc<Live>), RpcError> {
        let viewer = self
            .attachments()
            .get(id)
            .cloned()
            .ok_or_else(|| not_attached(id))?;
        let live = self
            .get_live(&viewer.terminal)
            .ok_or_else(|| not_attached(id))?;
        Ok((viewer, live))
    }

    fn active(&self, id: &str) -> Result<(Arc<Viewer>, Arc<Live>), RpcError> {
        let (viewer, live) = self.viewer(id)?;
        if viewer.observe {
            return Err(RpcError::invalid_params(format!(
                "attachment `{id}` only observes"
            )));
        }
        // The last viewer to act sets the size.
        let size = *viewer
            .size
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(size) = size {
            resize(&live, size);
        }
        Ok((viewer, live))
    }

    /// Keys from an attached viewer.
    pub fn input(&self, id: &str, bytes: &[u8]) -> Result<(), RpcError> {
        let (_, live) = self.active(id)?;
        live.link()
            .input(bytes)
            .map_err(|err| RpcError::new(ErrorKind::Unavailable, format!("lost the holder: {err}")))
    }

    pub fn resize_viewer(&self, id: &str, size: Size) -> Result<(), RpcError> {
        let (viewer, _) = self.viewer(id)?;
        *viewer
            .size
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(size);
        self.active(id).map(|_| ())
    }

    /// The viewer's window gained or lost focus. Passed on only to a program
    /// that asked for focus reports.
    pub fn focus(&self, id: &str, focused: bool) -> Result<(), RpcError> {
        let (_, live) = if focused {
            self.active(id)?
        } else {
            self.viewer(id)?
        };
        if live.screen().focus_reports() {
            let report: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
            let _ = live.link().input(report);
        }
        Ok(())
    }

    pub fn credit(&self, id: &str, bytes: u64) -> Result<(), RpcError> {
        let (viewer, _) = self.viewer(id)?;
        viewer.queue().credit(bytes);
        viewer.notify.notify_one();
        Ok(())
    }

    pub fn detach(&self, id: &str) -> Result<(), RpcError> {
        let (viewer, _) = self.viewer(id)?;
        viewer.close(Close::Detached);
        Ok(())
    }
}

fn resize(live: &Live, size: Size) {
    let mut screen = live.screen();
    if screen.size() != (size.cols, size.rows) {
        screen.resize(size.cols, size.rows);
        let _ = live.link().resize(size);
    }
}

/// Removes a viewer when its stream ends for any reason, including its
/// connection going away (the task is then dropped mid-await).
struct Leave {
    terminals: Arc<Terminals>,
    live: Arc<Live>,
    viewer: Arc<Viewer>,
}

impl Drop for Leave {
    fn drop(&mut self) {
        self.live
            .viewers()
            .retain(|v| !Arc::ptr_eq(v, &self.viewer));
        self.terminals.attachments().remove(&self.viewer.id);
    }
}

/// Send one viewer what its queue holds, as notifications, until it ends.
async fn stream(
    terminals: Arc<Terminals>,
    live: Arc<Live>,
    viewer: Arc<Viewer>,
    out: mpsc::Sender<String>,
) {
    let leave = Leave {
        terminals,
        live,
        viewer,
    };
    let (live, viewer) = (&leave.live, &leave.viewer);
    loop {
        let next = viewer.queue().next();
        let message = match next {
            Next::Wait => {
                viewer.notify.notified().await;
                continue;
            }
            Next::Output(bytes) => output(&viewer.id, &bytes, false),
            Next::Repaint => {
                let paint = {
                    let screen = live.screen();
                    let paint = screen.paint();
                    viewer.queue().repainted(paint.len());
                    paint
                };
                output(&viewer.id, &paint, true)
            }
            Next::Closed(why) => {
                let (reason, code) = match why {
                    Close::Detached => ("detached", None),
                    Close::Ended(code) => ("ended", code),
                };
                let params = json!({ "attach": viewer.id, "reason": reason, "exitCode": code });
                let _ = out
                    .send(kernel::rpc::notification("terminal.closed", &params).to_string())
                    .await;
                return;
            }
        };
        if out.send(message).await.is_err() {
            return;
        }
    }
}

fn output(id: &str, bytes: &[u8], repaint: bool) -> String {
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    let params = json!({ "attach": id, "data": data, "repaint": repaint });
    kernel::rpc::notification("terminal.output", &params).to_string()
}
