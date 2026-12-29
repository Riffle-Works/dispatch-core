//! The commands that are not one API call: running and stopping the core,
//! raw access, and help. Everything else is generated from the method table.

use std::fmt::Write as _;

use kernel::methods::MethodTable;

/// The program's name in usage lines.
pub const BIN: &str = "dispatch-core";

/// A command the binary implements itself.
#[derive(Debug, Clone, Copy)]
pub struct Builtin {
    pub words: &'static [&'static str],
    pub usage: &'static str,
    pub doc: &'static str,
}

pub const BUILTINS: &[Builtin] = &[
    Builtin {
        words: &["core", "run"],
        usage: "core run",
        doc: "Run the core in this terminal instead of the background.\n\n\
              Exits at once if another core already serves this session.",
    },
    Builtin {
        words: &["core", "restart"],
        usage: "core restart",
        doc: "Stop the core if it runs, start a new one, and show its status.",
    },
    Builtin {
        words: &["core", "logs"],
        usage: "core logs [--lines <n>]",
        doc: "Show the end of the background core's log (default 50 lines).",
    },
    Builtin {
        words: &["connect"],
        usage: "connect [--no-start | --on <machine>]",
        doc: "Carry the API over stdin and stdout, starting the core if needed.\n\n\
              One JSON-RPC message per line. A line that is not JSON is plain mode: \
              `project.list` or `project.add {\"path\":\"/src/app\"}`. \
              `ssh box dispatch-core connect` reaches another machine's core. \
              With --no-start, fail instead of starting a core that is not running. \
              With --on, carry it to the core on one of your machines (`machine list`) \
              the way this one reaches it.",
    },
    Builtin {
        words: &["server", "login"],
        usage: "server login <url> [--client <name>]",
        doc: "Sign this core in to a Dispatch server, such as https://app.dispatch.foo.\n\n\
              Prints a code to approve on the server's website, then waits. The device \
              token is kept in a private file in this core's state, never in the API; \
              `machine add <name> --server <url>` then links to the server. `--client` \
              names this device on the website.",
    },
    Builtin {
        words: &["discord", "connect"],
        usage: crate::discord::connect::USAGE,
        doc: crate::discord::connect::DOC,
    },
    Builtin {
        words: &["update"],
        usage: "update [--check]",
        doc: "Move this program to the newest release, then restart the core if it runs.\n\n\
              Downloads this system's build from the GitHub release, checks its SHA-256 \
              against the release's checksum file, and replaces this program in one \
              step. Terminals outlive the core, so running agents keep running. With \
              --check, only say whether a newer release is out. A program inside the \
              Dispatch app refuses: update the app instead. `DISPATCH_UPDATE_URL` \
              replaces the release list's address.",
    },
    Builtin {
        words: &["machine", "pace"],
        usage: "machine pace [<flags>]",
        doc: "Show the thresholds that make this machine busy, or change them.\n\n\
              With no flags, calls `machine.pace.get`; with any, `machine.pace.set`: \
              --load <per core>, --swap <MB a minute>, --disk <MB free>, --memory \
              warn|critical, --off, --on, --reset, and each mark's --*-calm (see \
              `machine pace set --help`). A busy \
              mark given alone brings its calm mark at today's ratio. The next sample \
              uses the change; nothing restarts.",
    },
    Builtin {
        words: &["slot", "run"],
        usage: crate::slot::USAGE,
        doc: crate::slot::DOC,
    },
    Builtin {
        words: &["slot", "guard"],
        usage: crate::slot_guard::USAGE,
        doc: crate::slot_guard::DOC,
    },
    Builtin {
        words: &["call"],
        usage: "call <method> [<params-json>]",
        doc: "Call any method by name with JSON params, and print the raw result.",
    },
    Builtin {
        words: &["mcp"],
        usage: "mcp",
        doc: "Serve MCP over stdin and stdout, for an agent.\n\n\
              The agent becomes a session: the one its terminal's token names, or a new \
              one named `<client>-<sid>` from its own session key (`DISPATCH_SESSION_ID`, \
              `CLAUDE_CODE_SESSION_ID`, `CODEX_SESSION_ID`, `GEMINI_SESSION_ID`). Its tools \
              are core calls made as that session. Configure it in an agent as \
              `{\"command\": \"dispatch-core\", \"args\": [\"mcp\"]}`.",
    },
    Builtin {
        words: &["mcp", "install"],
        usage: "mcp install [<client>...|all] [--project <dir>]",
        doc: "Add Dispatch's MCP server to an agent: claude-code, codex, cursor or claude-desktop.\n\n\
              Writes the agent's own config (`~/.claude.json`, `~/.codex/config.toml`, \
              `~/.cursor/mcp.json`, Claude Desktop's `claude_desktop_config.json`), keeping \
              every other server and setting and backing the file up first. The entry runs \
              this program by its absolute path and carries only `DISPATCH_CORE_HOME` and \
              `DISPATCH_SESSION` when they are not the defaults; never a token. Running it \
              again changes nothing. With no client, list the agents found on this machine; \
              `all` installs into each of them. `--project <dir>` writes the project's config \
              instead (`.mcp.json`, `.codex/config.toml`, `.cursor/mcp.json`).",
    },
    Builtin {
        words: &["mcp", "uninstall"],
        usage: "mcp uninstall <client>...|all [--project <dir>]",
        doc: "Take Dispatch's MCP server out of an agent's config, and nothing else.\n\n\
              The file is backed up first. A config without it is left as it is.",
    },
    Builtin {
        words: &["mcp", "status"],
        usage: "mcp status [--project <dir>]",
        doc: "Show, for each agent, whether its config runs Dispatch's MCP server.\n\n\
              Says where each config is, and when an entry runs a program other than this \
              one (an older install, say).",
    },
    Builtin {
        words: &["mcp", "hook"],
        usage: "mcp hook <client> <event>",
        doc: "Print what an agent's hook should show about waiting mail.\n\n\
              Reads the hook's JSON on stdin (`session_id`, `tool_name`, \
              `stop_hook_active`). Prints nothing without unread mail. On `Stop` (or \
              Gemini's `AfterAgent`) with direct mail it blocks the stop once; on other \
              events it adds the unread line as context. `<client>` is the name the MCP \
              joined with, such as `claude-code`.",
    },
    Builtin {
        words: &["schema"],
        usage: "schema",
        doc: "Print the API as an OpenRPC document.",
    },
    Builtin {
        words: &["help"],
        usage: "help [<command>...]",
        doc: "List every command, or show one command's help.",
    },
];

/// Find the builtin whose words begin `words`.
pub fn builtin(words: &[&str]) -> Option<&'static Builtin> {
    BUILTINS
        .iter()
        .filter(|b| b.words.len() <= words.len() && b.words.iter().zip(words).all(|(a, b)| a == b))
        .max_by_key(|b| b.words.len())
}

pub fn builtin_help(b: &Builtin) -> String {
    format!("Usage: {BIN} {}\n\n{}\n", b.usage, b.doc)
}

/// `dispatch-core help`.
pub fn overview(table: &MethodTable) -> String {
    let mut out = format!(
        "{BIN}: the Dispatch core, one background process per machine.\n\n\
         Any command starts the core when none runs. Each command below is one API call.\n\n\
         Commands:\n"
    );
    out.push_str(&kernel::cli::list(table, BIN));
    out.push_str("\nAlso:\n");
    let width = BUILTINS
        .iter()
        .map(|b| b.usage.len() + BIN.len() + 1)
        .max()
        .unwrap_or(0);
    for b in BUILTINS {
        let usage = format!("{BIN} {}", b.usage);
        let _ = writeln!(
            out,
            "  {usage:<width$}  {}",
            b.doc.lines().next().unwrap_or("")
        );
    }
    out.push_str(
        "\nOptions for every command:\n\
         \x20 --json     Print the raw JSON result (and errors as JSON).\n\
         \x20 --help     Show the command's help.\n\
         \x20 --version  Show the version.\n\n\
         Environment:\n\
         \x20 DISPATCH_SESSION    Which core to use (default `default`).\n\
         \x20 DISPATCH_CORE_HOME  Where sessions keep state (default ~/.local/share/dispatch/core).\n",
    );
    out
}
