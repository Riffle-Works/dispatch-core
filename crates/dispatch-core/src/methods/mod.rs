//! The core's own methods. Each module adds its methods, events, snapshot
//! parts and migrations to the one table.

pub mod auth;
pub(crate) mod automation;
mod bgtasks;
pub(crate) mod caller;
pub(crate) mod clock;
pub(crate) mod collection;
mod cowork;
mod doc;
pub(crate) mod followup;
mod import;
mod link;
pub(crate) mod machine;
mod machine_install;
mod machine_status;
pub mod manifest;
mod memory;
pub(crate) mod overseer;
pub(crate) mod planning;
pub mod project;
mod project_home;
mod project_move;
mod project_parent;
mod remote;
pub mod repo;
mod run_diff;
mod scripts;
mod session_remove;
mod sim;
mod skill;
pub mod sync;
pub(crate) mod task;

// One module per lane of `docs/plans/2026-12-06-linear-parity.md`, each
// registered in `register_lanes` by step C0 so no lane edits this file.
// Lane A owns `task/`; J and N live in `integrate`.
mod attach;
mod comment;
pub(crate) mod cycle;
mod favorite;
mod label;
mod notification;
pub mod person;
mod query;
pub(crate) mod template;
mod timed;
mod triage;
mod update;
mod view;
pub(crate) mod watch;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::{Access, MethodTable};
use kernel::rpc::RpcError;

use crate::homes::Homes;
use crate::links::Links;
use crate::paths::Paths;
use crate::team::blind::BlindLogs;

/// The modules that keep live state beside the database. The method table's
/// handlers share it; the serving core starts it once the kernel is open.
#[derive(Debug)]
pub struct Modules {
    pub terminals: Arc<terminals::Terminals>,
    pub sessions: Arc<sessions::Sessions>,
    pub operator: Arc<auth::OperatorToken>,
    /// Each project's log, opened on first use.
    pub homes: Arc<Homes>,
    /// Pipes to this person's other machines.
    pub links: Arc<Links>,
    /// Sealed projects this core hosts without their key.
    pub blind: Arc<BlindLogs>,
    /// Runs: agents working tasks in worktrees.
    pub runner: Arc<runner::Runner>,
    /// The Overseer's conversations, each turn in a held terminal.
    pub overseer: Arc<overseer::live::Live>,
    /// The built-in Discord gateway.
    pub discord: Arc<crate::discord::Discord>,
    /// Paired phones and the link to the remote relay.
    pub phones: Arc<crate::phone::Phones>,
    /// Mail between sessions, once the method table made it.
    pub mail: Arc<std::sync::OnceLock<Arc<messages::Mail>>>,
    /// The watch on how busy this machine is.
    pub machine: Arc<crate::machine_watch::Watch>,
    /// Setting up cloud machines.
    pub cloud: Arc<crate::cloud::Cloud>,
}

impl Modules {
    /// The modules of the core serving `paths`.
    pub fn for_paths(paths: &Paths) -> Result<Modules, RpcError> {
        let exe = std::env::current_exe()
            .map_err(|err| RpcError::internal(format!("find this program: {err}")))?;
        let terminals = terminals::Terminals::new(paths.terminals.clone(), exe.clone());
        let sessions = sessions::Sessions::new(
            sessions::operator_from_env(),
            sessions::stall_after_from_env(),
        );
        // Every core of the home shares them: the home is this user's.
        let slots = crate::slot::slots_in(paths.dir.parent().unwrap_or(&paths.dir));
        let machine = crate::machine_watch::Watch::new(slots.clone(), paths.dir.clone());
        let runner = runner::Runner::new(
            sessions.clone(),
            terminals.clone(),
            paths.dir.join("worktrees"),
            slots,
            exe.clone(),
        );
        runner.set_utc_offsets(crate::platform::utc_offset);
        let homes = Arc::new(Homes::new(paths.dir.join("projects")));
        let overseer = Arc::new(overseer::live::Live {
            terminals: terminals.clone(),
            exe,
            dir: paths.dir.join("overseer"),
            homes: homes.clone(),
            warm: std::sync::Mutex::default(),
            told: std::sync::Mutex::default(),
        });
        let links = Links::new(&paths.dir);
        let discord = Arc::new(crate::discord::Discord::new(
            links.secrets(),
            paths.dir.join("discord-posts.json"),
            sessions.clone(),
        ));
        Ok(Modules {
            overseer,
            terminals,
            sessions,
            runner,
            operator: Arc::default(),
            homes,
            discord,
            links,
            blind: BlindLogs::new(paths.dir.join("sealed")),
            phones: crate::phone::Phones::new(paths.dir.clone()),
            mail: Arc::default(),
            machine,
            cloud: Arc::new(crate::cloud::Cloud {
                dir: paths.dir.join("cloud"),
                shell: Arc::new(crate::cloud::shell::Real),
            }),
        })
    }

    /// Modules that are never started, for the schema and the CLI's help. No
    /// method runs over them, so nothing under `scratch` is ever opened.
    fn idle() -> Modules {
        let scratch = std::env::temp_dir().join("dispatch-core-schema");
        let terminals = terminals::Terminals::new(PathBuf::new(), PathBuf::from("dispatch-core"));
        let sessions = sessions::Sessions::new("me".into(), sessions::STALL_AFTER);
        let slots = runner::slots::Slots {
            dir: scratch.join("check-slots"),
            count: runner::slots::DEFAULT_SLOTS,
        };
        let machine = crate::machine_watch::Watch::new(slots.clone(), scratch.clone());
        let runner = runner::Runner::new(
            sessions.clone(),
            terminals.clone(),
            scratch.join("worktrees"),
            slots,
            PathBuf::from("dispatch-core"),
        );
        let homes = Arc::new(Homes::new(scratch.join("projects")));
        let overseer = Arc::new(overseer::live::Live {
            terminals: terminals.clone(),
            exe: PathBuf::from("dispatch-core"),
            dir: scratch.join("overseer"),
            homes: homes.clone(),
            warm: std::sync::Mutex::default(),
            told: std::sync::Mutex::default(),
        });
        let links = Links::new(Path::new(&scratch));
        let discord = Arc::new(crate::discord::Discord::new(
            links.secrets(),
            scratch.join("discord-posts.json"),
            sessions.clone(),
        ));
        Modules {
            overseer,
            terminals,
            sessions,
            runner,
            operator: Arc::default(),
            homes,
            discord,
            links,
            blind: BlindLogs::new(scratch.join("sealed")),
            phones: crate::phone::Phones::new(scratch.join("phones")),
            mail: Arc::default(),
            machine,
            cloud: Arc::new(crate::cloud::Cloud {
                dir: scratch.join("cloud"),
                shell: Arc::new(crate::cloud::shell::Real),
            }),
        }
    }

    /// Start serving: reconnect to whatever outlived the last core, and
    /// bring up the links to other machines.
    pub fn start(&self, kernel: &Arc<Kernel>, paths: &Paths) -> Result<(), RpcError> {
        self.operator.mint(paths)?;
        self.homes.set_device(self.links.secrets().device()?.id());
        self.homes
            .set_operator(self.sessions.reader.operator.clone());
        self.sessions.start(kernel)?;
        self.terminals.start(kernel)?;
        self.links.start(kernel.clone(), self.homes.clone());
        self.runner.start(kernel);
        self.machine.start(kernel, self.runner.clone());
        self.recover(kernel);
        let board = task::board::Board {
            homes: self.homes.clone(),
            links: self.links.clone(),
            sessions: self.sessions.clone(),
        };
        overseer::start(kernel, board, self.overseer.clone());
        crate::team::connection::start(
            kernel,
            self.sessions.reader.operator.clone(),
            paths.dir.join("overseer").join("grader"),
        );
        watch::start_worker(kernel, self.runner.clone());
        let shared = Arc::new(crate::links::team::Shared {
            kernel: Arc::downgrade(kernel),
            homes: self.homes.clone(),
            links: self.links.clone(),
        });
        self.sessions.set_teammates(shared.clone());
        self.runner.set_remote(shared);
        self.runner
            .set_forge(std::sync::Arc::new(sync::GithubForge));
        self.phones.start(kernel);
        if let Err(e) = self.discord.start(kernel) {
            eprintln!("discord gateway did not start: {}", e.message);
        }
        Ok(())
    }
}

impl Modules {
    /// What the last core left hanging, now that terminals are found again:
    /// Overseer turns whose host is gone go on in a new turn (runs are the
    /// runner's, in `runner.start`), and the tool gates of every session
    /// gone with them are withdrawn, saying why: the resumed agent asks
    /// again. Questions left open by runs that ended are withdrawn too, and
    /// team removals cut short can be approved again.
    fn recover(&self, kernel: &Kernel) {
        if let Err(err) = overseer::recover::orphans(kernel) {
            eprintln!(
                "overseer: look for turns whose host is gone: {}",
                err.message
            );
        }
        if let Err(err) = overseer::recover::resume_due(kernel, &self.overseer) {
            eprintln!("overseer: resume turns cut short: {}", err.message);
        }
        if let Some(mail) = self.mail.get()
            && let Err(err) = overseer::recover::release_reads(kernel, mail)
        {
            eprintln!("overseer: let reads asked about go on: {}", err.message);
        }
        if let Some(mail) = self.mail.get()
            && let Err(err) = kernel.write(|w| mail.withdraw_gone(w))
        {
            eprintln!("gates: withdraw those of sessions gone: {}", err.message);
        }
        if let Err(err) = kernel.write(|w| runner::over::withdraw_stale(&self.runner, w)) {
            eprintln!("runs: withdraw what runs that ended asked: {}", err.message);
        }
        if let Err(err) = kernel.write(crate::team::departure::release_all) {
            eprintln!("teams: release removals cut short: {}", err.message);
        }
    }
}

/// The core's whole method table over modules that never start, for the
/// schema, the CLI's help and in-process tests.
pub fn table() -> MethodTable {
    table_for(&Modules::idle())
}

/// The method table over idle modules, but with projects' logs in `homes`,
/// for in-process tests that read those logs.
#[cfg(test)]
pub fn table_with(homes: Arc<Homes>) -> MethodTable {
    let mut modules = Modules::idle();
    modules.overseer = Arc::new(overseer::live::Live {
        terminals: modules.overseer.terminals.clone(),
        exe: modules.overseer.exe.clone(),
        dir: modules.overseer.dir.clone(),
        homes: homes.clone(),
        warm: std::sync::Mutex::default(),
        told: std::sync::Mutex::default(),
    });
    modules.homes = homes;
    table_for(&modules)
}

/// The core's whole method table (the kernel adds its own methods to it).
pub fn table_for(modules: &Modules) -> MethodTable {
    let mut table = MethodTable::new();
    auth::register(&mut table, &modules.operator);
    project::register(&mut table, modules.homes.clone());
    repo::register(&mut table);
    scripts::register(&mut table);
    terminals::register(&mut table, &modules.terminals);
    sessions::register(&mut table, &modules.sessions, &modules.terminals);
    let mail = messages::register(&mut table, &modules.sessions, &modules.terminals);
    let _ = modules.mail.set(mail.clone());
    mail.set_kin(modules.runner.clone());
    modules.runner.set_mail(&mail);
    mail.set_remote(Arc::new(crate::links::teammail::TeamPost {
        homes: modules.homes.clone(),
        links: modules.links.clone(),
    }));
    machine::register(&mut table, &modules.links);
    crate::login::register(&mut table, &modules.links);
    machine_status::register(&mut table, &modules.machine, &modules.links);
    remote::register(&mut table, &modules.links);
    crate::cloud::register(&mut table, &modules.cloud, &modules.links);
    table.add_migrations(crate::links::outbox::MIGRATIONS);
    table.add_migrations(crate::links::team::MIGRATIONS);
    table.add_migrations(crate::links::teammail::MIGRATIONS);
    let board = task::register(
        &mut table,
        modules.homes.clone(),
        modules.links.clone(),
        modules.sessions.clone(),
    );
    runner::register(&mut table, &modules.runner);
    run_diff::register(&mut table, &modules.sessions);
    session_remove::register(&mut table, modules);
    link::register(&mut table, &board, &modules.links);
    clock::register(&mut table);
    project_move::register(&mut table, &board, &modules.links);
    crate::team::blind::register(&mut table, &modules.blind);
    crate::links::batch::register(&mut table);
    let member = crate::team::member::Member {
        links: modules.links.clone(),
        secrets: modules.links.secrets(),
        homes: modules.homes.clone(),
    };
    crate::team::member::register(&mut table, &member);
    crate::team::shared::register(&mut table, &member);
    crate::team::departure::register(&mut table, &member);
    crate::team::members::register(&mut table, modules.links.secrets());
    crate::team::connection::register(&mut table, &modules.sessions.reader.operator);
    doc::register(&mut table, &board);
    memory::register(&mut table, &board);
    sync::register(&mut table, &board);
    planning::register(&mut table, &board);
    overseer::register(&mut table, &board, &modules.overseer);
    automation::register(&mut table, &board, &modules.overseer);
    collection::register(&mut table, &board);
    followup::register(&mut table);
    bgtasks::register(&mut table);
    cowork::register(&mut table, &modules.terminals, modules.homes.chats());
    sim::register(&mut table);
    skill::register(&mut table);
    watch::register(&mut table, &board);
    register_lanes(&mut table, &board);
    crate::discord::methods::register(&mut table, &modules.discord);
    crate::phone::methods::register(&mut table, &modules.phones);
    open_to_runs(&mut table);
    open_to_phones(&mut table);
    table
}

/// The Linear parity lanes' methods, each from its own module.
fn register_lanes(table: &mut MethodTable, board: &task::board::Board) {
    query::register(table, board); // B
    view::register(table, board); // B
    favorite::register(table, board); // B
    person::register(table, board); // C
    label::register(table, board); // D
    notification::register(table, board); // E
    comment::register(table, board); // F
    update::register(table, board); // G
    cycle::register(table, board); // H
    attach::register(table, board); // I
    triage::register(table, board); // K
    template::register(table, board); // L
    crate::auth_tokens::register(table, board); // O
    crate::webhooks::register(table, board); // O
    crate::slack::register(table, board); // O
}

/// What a paired phone may call: what its person does from a pocket. Read
/// runs, tasks, docs, milestones, what needs them and the Overseer; answer
/// gates and questions; say something to a run's agent; start, stop, review,
/// merge and send back runs; create tasks and move them across the board;
/// talk to the Overseer. Never terminals, files, keys, tokens, teams,
/// machines, pairing or stopping the core: a lost phone must not be a shell
/// on this machine. Inside these a phone is its person (`caller::principal`).
fn open_to_phones(table: &mut MethodTable) {
    for name in [
        // Reading (the kernel opens `core.status` and `events.subscribe`).
        "project.list",
        "task.list",
        "task.get",
        "task.next",
        "run.list",
        "run.get",
        "run.log",
        "run.diff",
        "gate.get",
        "message.thread",
        "overseer.attention",
        "overseer.actions",
        "overseer.status",
        "overseer.brief.get",
        "machine.status",
        "overseer.conversation",
        "overseer.conversations",
        "doc.list",
        "doc.get",
        "planning.progress",
        "milestone.progress",
        // Which MCP servers agents get; choosing them stays on this machine.
        "connector.list",
        // Deciding.
        "overseer.answer",
        "gate.answer",
        "team.depart",
        "connection.answer",
        "run.merge",
        "run.sendBack",
        "run.review",
        "run.stop",
        // A word to a run's agent, as `run.sendBack` and answering its
        // question already are, but while it works too. Never an approval:
        // a gate waits for its own answer.
        "run.message",
        "milestone.stop",
        "task.create",
        // Talking to the Overseer.
        "overseer.say",
        "overseer.end",
    ] {
        table.open_to_phone(name);
    }
    // Starting work, but only with the core's own agent settings: a program,
    // its environment or a permission mode from a phone would make a lost
    // phone a way to run anything here; `on` would reach other machines.
    table.open_to_phone_without("run.start", &["program", "env", "mode", "on"]);
    table.open_to_phone_without("milestone.dispatch", &["mode"]);
    // Replying as the person, never as someone else.
    table.open_to_phone_without("message.reply", &["as"]);
    // Moving a task on the board: its status, title, priority and assignee,
    // never any field by name.
    table.open_to_phone_without("task.set", &["fields"]);
}

/// What a run's session may call besides the session-tier methods its own
/// crates declare: read, search and save the team docs and memory of the
/// project its folder is in (a run's edit to an accepted doc, or its lesson,
/// becomes a proposal). `Board::project` keeps it to that project and the
/// shelves keep personal entries from it, from any session but an
/// Overseer's (`memory::place`). Deciding a proposal needs a
/// person; everything else, the Overseer's cross-project reads included,
/// stays with the operator.
fn open_to_runs(table: &mut MethodTable) {
    for name in [
        "doc.list",
        "doc.get",
        "doc.search",
        "doc.save",
        "doc.link",
        "memory.list",
        "memory.search",
        "memory.get",
        "memory.save",
    ] {
        table.set_access(name, Access::Session);
    }
    for name in ["doc.decide", "memory.decide"] {
        table.set_access(name, Access::Decide);
    }
}

/// The whole API's method table (the core's methods plus the kernel's
/// own), for the schema, the command reference, the CLI and the MCP tools.
///
/// Built once per process and shared, and without a store: the MCP server
/// reads it once per tool while an agent waits on its `initialize`.
pub fn api_table() -> &'static MethodTable {
    static TABLE: std::sync::OnceLock<MethodTable> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| kernel::with_kernel_methods(table()))
}

/// The whole API over a scratch in-memory store, for in-process tests that
/// need a kernel but no session's state.
#[cfg(test)]
pub fn api() -> &'static Kernel {
    static API: std::sync::OnceLock<Kernel> = std::sync::OnceLock::new();
    API.get_or_init(|| {
        let info = kernel::CoreInfo {
            name: "dispatch-core".into(),
            version: kernel::VERSION.into(),
            session: "none".into(),
        };
        Kernel::in_memory(info, table(), kernel::events::EventConfig::default())
            .expect("an in-memory store opens")
    })
}

/// The OpenRPC document for the whole API.
pub fn openrpc() -> serde_json::Value {
    kernel::schema::openrpc("Dispatch core", api_table())
}

#[cfg(test)]
mod subscribe_tests;

#[cfg(test)]
mod api_tests {
    #[test]
    fn a_phone_may_talk_to_a_runs_agent_but_never_reach_this_machine() {
        let table = super::api_table();
        let phone = |name: &str| table.get(name).expect(name).phone;
        assert!(phone("run.message"));
        for name in ["run.heard", "terminal.open", "task.attach", "phone.pair"] {
            assert!(!table.get(name).is_some_and(|d| d.phone), "{name}");
        }
    }

    #[test]
    fn the_api_is_built_once_and_shared() {
        // The MCP server's tools each read it; one build serves them all.
        assert!(std::ptr::eq(super::api_table(), super::api_table()));
    }
}
