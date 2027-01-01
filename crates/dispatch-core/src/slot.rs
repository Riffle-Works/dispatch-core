//! `slot run -- <command>`: run a heavy command (a build, the project's
//! checks) holding one of the machine's check slots, the same ones the
//! core's checks take. Agents are asked to use it; nothing makes them.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use kernel::rpc::RpcError;
use runner::jobs::Ticket;
use runner::slots::{Slots, WAITING, busy_reason, count};

pub const USAGE: &str = "slot run [--wait <seconds>] -- <command>...";
pub const DOC: &str = "Run a heavy command once one of this machine's check slots is free.\n\n\
    The slots are the ones a run's checks take (one by default; \
    `DISPATCH_CHECK_SLOTS` sets how many), shared by every core of this home, so \
    two builds never run at once. Who asked first gets the next one. Waits while every \
    slot is held, or while this \
    machine is busy (memory pressure, CPU load, swap growth, a nearly full disk), saying \
    so once on stderr, then runs the command as given, without a shell, and exits with \
    its code.\n\n\
    With `--wait <seconds>` it gives up after that long without a slot: the command \
    never ran, and it exits with 75. Use it where the caller has a time limit of its own.\n\n\
    Started by a run's agent, it is that run's job: if the agent's turn ends first, the run \
    waits for it, and the agent is resumed with its exit code.";

/// The exit code for a wait that ran out: `EX_TEMPFAIL`, try again later.
const GAVE_UP: i32 = 75;

/// How often a wait looks for a free slot.
const LOOK: Duration = Duration::from_millis(250);

/// The check slots of the core home `home`.
pub fn slots_in(home: &Path) -> Slots {
    Slots {
        dir: home.join("check-slots"),
        count: count(std::env::var("DISPATCH_CHECK_SLOTS").ok().as_deref()),
    }
}

/// The command `args` (the program's own, untouched) asks `slot run` for,
/// when they are a `slot run`.
pub fn wanted(args: &[String]) -> Option<&[String]> {
    let rest = args.strip_prefix(&["slot".to_owned(), "run".to_owned()])?;
    // Help, or no command at all, is the CLI's to answer.
    if rest.is_empty() || matches!(rest[0].as_str(), "--help" | "-h") {
        return None;
    }
    Some(rest.strip_prefix(&["--".to_owned()]).unwrap_or(rest))
}

/// The longest wait `--wait <seconds>` allows, when `asked` starts with one,
/// and the command after it.
fn limited(asked: &[String]) -> Result<(Option<Duration>, &[String]), RpcError> {
    let Some(rest) = asked.strip_prefix(&["--wait".to_owned()]) else {
        return Ok((None, asked));
    };
    let Some((secs, command)) = rest
        .split_first()
        .and_then(|(n, command)| Some((n.parse().ok()?, command)))
    else {
        return Err(RpcError::invalid_params(
            "--wait takes a whole number of seconds",
        ));
    };
    let command = command.strip_prefix(&["--".to_owned()]).unwrap_or(command);
    Ok((Some(Duration::from_secs(secs)), command))
}

/// Wait for a slot, run the command `asked` for holding it, and answer its
/// exit code.
pub fn run(asked: &[String]) -> Result<i32, RpcError> {
    let (limit, command) = limited(asked)?;
    let Some((program, args)) = command.split_first() else {
        return Err(RpcError::invalid_params(format!(
            "usage: dispatch-core {USAGE}"
        )));
    };
    let home = crate::paths::core_home(
        std::env::var_os("DISPATCH_CORE_HOME"),
        crate::platform::data_root(),
    )?;
    let slots = slots_in(&home);
    // A run's agent may leave this behind: its run then waits on it.
    let mut ticket = ticket(&slots, command);
    // Each kind of wait is said once.
    let (mut said_busy, mut said_slot) = (false, false);
    let began = Instant::now();
    let mut place = None;
    let _slot = loop {
        if let Some(why) = slots.busy(kernel::now_ms()) {
            slots.wait_in_line(&mut place);
            if !said_busy {
                eprintln!("dispatch-core: {}", busy_reason(&why));
                said_busy = true;
            }
        } else if let Some(slot) = slots.take_in_line(&mut place)? {
            break slot;
        } else if !said_slot {
            eprintln!("dispatch-core: {WAITING} ({} in use)", slots.count);
            said_slot = true;
        }
        if let Some(limit) = limit.filter(|l| began.elapsed() >= *l) {
            eprintln!(
                "dispatch-core: no check slot after {} s; the command did not run",
                limit.as_secs()
            );
            if let Some(t) = ticket {
                t.ended(GAVE_UP);
            }
            return Ok(GAVE_UP);
        }
        std::thread::sleep(LOOK);
    };
    if let Some(t) = &mut ticket {
        t.running();
    }
    drop(place);
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| RpcError::invalid_params(format!("run {program}: {e}")));
    let code = status.map(|s| s.code().unwrap_or(1));
    if let Some(t) = ticket {
        t.ended(*code.as_ref().unwrap_or(&1));
    }
    code
}

/// The record of this job, when a run's agent started it.
fn ticket(slots: &Slots, command: &[String]) -> Option<Ticket> {
    let run = std::env::var("DISPATCH_RUN").ok()?;
    let session = std::env::var("DISPATCH_TERMINAL").ok()?;
    Ticket::open(slots, &run, &session, command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(w: &[&str]) -> Vec<String> {
        w.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_command_is_everything_after_slot_run_and_its_marker() {
        let a = words(&["slot", "run", "--", "cargo", "test", "--json", "-h"]);
        assert_eq!(wanted(&a).unwrap(), &a[3..]);
        let b = words(&["slot", "run", "just", "check"]);
        assert_eq!(wanted(&b).unwrap(), &b[2..]);
        assert!(wanted(&words(&["slot"])).is_none());
        assert!(wanted(&words(&["slot", "run", "--help"])).is_none());
        assert!(wanted(&words(&["slot", "run"])).is_none());
        assert!(wanted(&words(&["run", "list"])).is_none());
    }

    #[test]
    fn a_wait_limit_comes_before_the_command_and_is_whole_seconds() {
        let a = words(&["--wait", "60", "--", "just", "check"]);
        assert_eq!(
            limited(&a).unwrap(),
            (Some(Duration::from_secs(60)), &a[3..])
        );
        let b = words(&["just", "--wait", "60"]);
        assert_eq!(limited(&b).unwrap(), (None, &b[..]), "the command's own");
        assert!(limited(&words(&["--wait", "soon", "--", "just"])).is_err());
        assert!(limited(&words(&["--wait"])).is_err());
    }
}
