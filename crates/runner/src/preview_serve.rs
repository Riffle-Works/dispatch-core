//! Starting a run's preview: in a terminal that observers prepare nothing
//! for (no session token is minted; the preview never calls the core),
//! under `env -i` with a scrubbed environment ([`crate::clean_env`]) and
//! a scratch home, told to bind to loopback. It is up once its `ready` URL
//! answers, and refused if it also answers on another of this machine's
//! addresses.

use std::path::Path;
use std::time::Duration;

use crate::pipeline::Ctx;
use crate::preview::{self, Plan, READY_TIMEOUT};

/// The argv that runs `command` with exactly `env`: `env -i` drops
/// everything the terminal's holder would pass on.
pub fn argv(command: &str, env: &[(String, String)]) -> Vec<String> {
    let mut argv = vec!["/usr/bin/env".to_owned(), "-i".to_owned()];
    argv.extend(env.iter().map(|(k, v)| format!("{k}={v}")));
    argv.extend(["/bin/sh".to_owned(), "-c".to_owned(), command.to_owned()]);
    argv
}

/// Start `plan` in `dir` with its home in `home`, and wait until it
/// answers on loopback alone. Its terminal, or why it did not come up (the
/// terminal is stopped then).
pub(crate) fn serve(
    cx: &Ctx<'_>,
    dir: &Path,
    plan: &Plan,
    name: &str,
    home: &Path,
) -> Result<String, String> {
    std::fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let vars: Vec<(String, String)> = std::env::vars().collect();
    let mut env = crate::clean_env::scrubbed(&vars, home);
    env.extend(plan.env());
    let new = terminals::store::New {
        name: Some(format!("{name}-{}", kernel::now_ms())),
        argv: argv(&plan.command, &env),
        cwd: dir.to_string_lossy().into_owned(),
        keep: false,
        parent: None,
        outlive: false,
        conversation: None,
    };
    let t = cx
        .runner
        .terminals
        .run_bare(cx.kernel, &new, Vec::new())
        .map_err(|e| format!("the preview did not start: {}", e.message))?;
    let alive = || {
        cx.kernel
            .read(|c| terminals::store::get(c, &t.id))
            .ok()
            .flatten()
            .is_some_and(|t| {
                matches!(
                    t.state,
                    terminals::store::State::Starting | terminals::store::State::Live
                )
            })
    };
    let up = preview::wait_ready(&plan.ready, READY_TIMEOUT, alive).and_then(|()| {
        let port = preview::parse_url(&plan.url).map_or(0, |(_, p, _)| p);
        match preview::exposed(port, &preview::local_addresses(), Duration::from_secs(1)) {
            Some(at) => Err(format!(
                "the preview also answers on {at}, beyond this machine; bind it to {} \
                 (`{{host}}` in the command, or `$HOST`)",
                preview::HOST
            )),
            None => Ok(()),
        }
    });
    match up {
        Ok(()) => Ok(t.id),
        Err(why) => {
            let _ = cx.runner.terminals.kill(cx.kernel, &t.id);
            Err(why)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_runs_with_exactly_the_scrubbed_environment() {
        let env = vec![
            ("PATH".to_owned(), "/usr/bin".to_owned()),
            ("HOME".to_owned(), "/scratch home".to_owned()),
        ];
        assert_eq!(
            argv("pnpm dev --host $HOST", &env),
            [
                "/usr/bin/env",
                "-i",
                "PATH=/usr/bin",
                "HOME=/scratch home",
                "/bin/sh",
                "-c",
                "pnpm dev --host $HOST"
            ]
        );
    }
}
