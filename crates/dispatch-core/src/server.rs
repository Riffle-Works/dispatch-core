//! The core process: open the database, listen on the socket, serve.

use std::sync::Arc;

use kernel::conn::serve_lines;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use kernel::{CoreInfo, Kernel};

use crate::paths::Paths;
use crate::{lifecycle, methods, platform};

/// What this build calls itself.
pub fn info(paths: &Paths) -> CoreInfo {
    CoreInfo {
        name: "dispatch-core".into(),
        version: kernel::VERSION.into(),
        session: paths.session.clone(),
    }
}

/// Run the core in this process until it is asked to stop.
pub fn run(paths: &Paths) -> Result<(), RpcError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| RpcError::internal(format!("start the runtime: {err}")))?;
    let served = runtime.block_on(serve(paths));
    // Work still blocked (a held wait, a stuck call) never holds the exit.
    runtime.shutdown_timeout(SHUTDOWN_GRACE);
    served
}

/// How long a stopped core waits for calls still running before it exits.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// How long a stopping core keeps running so the answer to `core.stop`
/// (and anything else in flight) reaches its client.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_millis(100);

async fn serve(paths: &Paths) -> Result<(), RpcError> {
    if let Some(line) = crate::paths::moved_notice(paths) {
        log(&line);
    }
    platform::make_private_dir(&paths.dir)
        .map_err(|err| RpcError::internal(format!("create {}: {err}", paths.dir.display())))?;
    // The lock is held until this function returns and `_lock` drops.
    let Some(_lock) = lifecycle::try_lock(paths)? else {
        log("another core already serves this session; exiting");
        return Ok(());
    };
    std::fs::write(&paths.pid, format!("{}\n", std::process::id()))
        .map_err(|err| RpcError::internal(format!("write {}: {err}", paths.pid.display())))?;
    let modules = methods::Modules::for_paths(paths)?;
    let kernel = Arc::new(Kernel::open(
        info(paths),
        methods::table_for(&modules),
        &paths.db,
        EventConfig::default(),
    )?);
    modules.start(&kernel, paths)?;
    crate::watchdog::hear_stop(&kernel, vec![paths.socket.clone(), paths.pid.clone()]);
    crate::watchdog::watch_store(&kernel);
    crate::watchdog::exit_with_owner(&kernel);
    let mut listener = platform::listen(&paths.socket)?;
    log(&format!(
        "core listening on {} (pid {})",
        paths.socket.display(),
        std::process::id()
    ));
    if let Err(err) = runner::start::login_session() {
        log(&format!("warning: {}", err.message));
    }

    let board = crate::methods::task::board::Board {
        homes: modules.homes.clone(),
        links: modules.links.clone(),
        sessions: modules.sessions.clone(),
    };
    let syncing = tokio::spawn(sync_timer(kernel.clone(), board));
    loop {
        tokio::select! {
            accepted = platform::accept(&mut listener) => match accepted {
                Ok((read, write)) => {
                    let kernel = kernel.clone();
                    // Nobody is trusted for reaching the socket: each connection proves who it is.
                    tokio::spawn(serve_lines(kernel, Caller::anonymous(Transport::Socket), read, write));
                }
                Err(err) => log(&format!("accept failed: {err}")),
            },
            () = kernel.stop_requested() => {
                tokio::time::sleep(STOP_GRACE).await;
                break;
            }
        }
    }
    syncing.abort();
    let _ = std::fs::remove_file(&paths.socket);
    let _ = std::fs::remove_file(&paths.pid);
    log("core stopped");
    Ok(())
}

/// How often the core looks for sync passes that are due, unless
/// `DISPATCH_SYNC_TICK_MS` says otherwise (tests do).
const SYNC_TICK: std::time::Duration = std::time::Duration::from_secs(15);

fn sync_tick() -> std::time::Duration {
    std::env::var("DISPATCH_SYNC_TICK_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .filter(|ms| *ms > 0)
        .map_or(SYNC_TICK, std::time::Duration::from_millis)
}

/// Run due sync passes on a timer, off the async threads (they block on
/// HTTP). Each connection keeps its own interval; only projects whose line
/// names this core as syncer are synced. The daily allocation rides the same
/// timer.
async fn sync_timer(kernel: Arc<Kernel>, board: crate::methods::task::board::Board) {
    let mut tick = tokio::time::interval(sync_tick());
    loop {
        tick.tick().await;
        let (k, b) = (kernel.clone(), board.clone());
        let _ = tokio::task::spawn_blocking(move || {
            methods::sync::run_due(&k, &b);
            methods::person::run_due(&k, &b);
            methods::planning::run_daily(&k, &b);
            methods::task::run_daily(&k, &b);
            methods::cycle::run_daily(&k, &b);
            methods::template::run_daily(&k, &b);
            crate::webhooks::run_due(&k);
            crate::slack::run_due(&k, &b);
        })
        .await;
    }
}

/// One line in the core's log (its stderr, which the starter points at
/// `core.log`).
pub fn log(line: &str) {
    eprintln!("{} {line}", kernel::now_ms());
}
