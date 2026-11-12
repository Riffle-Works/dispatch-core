//! The core process: open the database, listen on the socket, serve.

use std::sync::Arc;

use kernel::conn::serve_lines;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use kernel::{CoreInfo, Kernel};

use crate::paths::Paths;
use crate::{methods, platform};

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
    runtime.block_on(serve(paths))
}

async fn serve(paths: &Paths) -> Result<(), RpcError> {
    platform::make_private_dir(&paths.dir)
        .map_err(|err| RpcError::internal(format!("create {}: {err}", paths.dir.display())))?;
    let kernel = Arc::new(Kernel::open(
        info(paths),
        methods::table(),
        &paths.db,
        EventConfig::default(),
    )?);
    let listener = platform::listen(&paths.socket)?;
    log(&format!(
        "core listening on {} (pid {})",
        paths.socket.display(),
        std::process::id()
    ));

    let stop = platform::stop_requested();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let (read, write) = stream.into_split();
                    let kernel = kernel.clone();
                    tokio::spawn(serve_lines(kernel, Caller::new(Transport::Socket), read, write));
                }
                Err(err) => log(&format!("accept failed: {err}")),
            },
            () = &mut stop => break,
        }
    }
    let _ = std::fs::remove_file(&paths.socket);
    log("core stopped");
    Ok(())
}

/// One line in the core's log (its stderr, which the starter points at
/// `core.log`).
pub fn log(line: &str) {
    eprintln!("{} {line}", kernel::now_ms());
}
