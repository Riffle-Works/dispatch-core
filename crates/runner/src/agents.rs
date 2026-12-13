//! Which agents the runner can start and what each one can do.
//!
//! Claude Code and Codex speak a protocol: approvals, cost, turns and a
//! session to resume. Every other agent runs one-shot from a preset (today's
//! `executors/cliPresets.ts`), with its limits said out loud: it cannot ask
//! a person anything, report cost, or be resumed.

use kernel::rpc::RpcError;

use crate::model::{Adapter, Mode};

/// One-shot presets: each agent's documented "run this prompt and exit".
pub const PRESETS: &[(&str, &[&str])] = &[
    ("gemini", &["gemini", "-p", "{prompt}"]),
    ("qwen", &["qwen", "-p", "{prompt}"]),
    ("cursor-agent", &["cursor-agent", "-p", "{prompt}"]),
    ("opencode", &["opencode", "run", "{prompt}"]),
    ("crush", &["crush", "run", "{prompt}"]),
    ("goose", &["goose", "run", "-t", "{prompt}"]),
    ("aider", &["aider", "--yes-always", "--message", "{prompt}"]),
];

/// An agent the runner knows how to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub name: String,
    pub adapter: Adapter,
    /// The program to run.
    pub program: String,
    /// A one-shot agent's argv, `{prompt}` where the prompt goes.
    pub template: Vec<String>,
}

/// What an adapter can and cannot do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Abilities {
    /// It can stop at a tool call and wait for a person.
    pub gates: bool,
    /// It reports what it spent.
    pub cost: bool,
    /// Its session can be picked up again (for fix rounds).
    pub resume: bool,
}

impl Adapter {
    pub fn abilities(self) -> Abilities {
        match self {
            Adapter::Claude => Abilities {
                gates: true,
                cost: true,
                resume: true,
            },
            // Codex reports tokens, not dollars.
            Adapter::Codex => Abilities {
                gates: true,
                cost: false,
                resume: true,
            },
            Adapter::OneShot => Abilities {
                gates: false,
                cost: false,
                resume: false,
            },
        }
    }

    /// The mode a run gets when the dispatcher names none.
    pub fn default_mode(self) -> Mode {
        if self.abilities().gates {
            Mode::Auto
        } else {
            Mode::BypassPermissions
        }
    }
}

/// Find agent `name`, with its program replaced by `program` when given.
pub fn resolve(name: &str, program: Option<&str>) -> Result<Agent, RpcError> {
    let (adapter, default, template) = match name {
        "claude" => (Adapter::Claude, "claude".to_owned(), Vec::new()),
        "codex" => (Adapter::Codex, "codex".to_owned(), Vec::new()),
        _ => {
            let Some((_, argv)) = PRESETS.iter().find(|(n, _)| *n == name) else {
                let known: Vec<&str> = ["claude", "codex"]
                    .into_iter()
                    .chain(PRESETS.iter().map(|(n, _)| *n))
                    .collect();
                return Err(RpcError::invalid_params(format!(
                    "no agent `{name}`; use one of: {}",
                    known.join(", ")
                )));
            };
            let template: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
            (Adapter::OneShot, template[0].clone(), template)
        }
    };
    let program = program.map_or(default, str::to_owned);
    let mut template = template;
    if let Some(first) = template.first_mut() {
        first.clone_from(&program);
    }
    Ok(Agent {
        name: name.to_owned(),
        adapter,
        program,
        template,
    })
}

/// Refuse a mode the agent cannot honor: a one-shot agent has no way to stop
/// and ask, so any mode that may need a person is refused at dispatch.
pub fn check_mode(agent: &Agent, mode: Mode) -> Result<(), RpcError> {
    if mode.needs_gates() && !agent.adapter.abilities().gates {
        return Err(RpcError::invalid_params(format!(
            "`{}` runs one-shot: it cannot stop at a tool call to ask a person, so mode `{}` \
             cannot be honored",
            agent.name,
            serde_json::to_value(mode)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        ))
        .hint("Dispatch it with `--mode bypassPermissions`, or use `claude` or `codex`."));
    }
    Ok(())
}

/// A one-shot agent's argv with the prompt put in.
pub fn one_shot_argv(template: &[String], prompt: &str) -> Vec<String> {
    template
        .iter()
        .map(|a| a.replace("{prompt}", prompt))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_one_shot_agent_refuses_a_mode_that_needs_a_person() {
        let gemini = resolve("gemini", None).unwrap();
        assert_eq!(gemini.adapter, Adapter::OneShot);
        assert!(check_mode(&gemini, Mode::Manual).is_err());
        assert!(check_mode(&gemini, Mode::AcceptEdits).is_err());
        assert!(check_mode(&gemini, Mode::BypassPermissions).is_ok());
        assert_eq!(Adapter::OneShot.default_mode(), Mode::BypassPermissions);
        let claude = resolve("claude", Some("/x/fake")).unwrap();
        assert!(check_mode(&claude, Mode::Manual).is_ok());
        assert_eq!(claude.program, "/x/fake");
        assert_eq!(Adapter::Claude.default_mode(), Mode::Auto);
        assert_eq!(Adapter::Codex.default_mode(), Mode::Auto);
        assert_eq!(Mode::Auto.claude_word(), "auto");
    }

    #[test]
    fn presets_take_the_program_and_the_prompt() {
        let aider = resolve("aider", Some("/bin/aider2")).unwrap();
        assert_eq!(
            one_shot_argv(&aider.template, "do it"),
            ["/bin/aider2", "--yes-always", "--message", "do it"]
        );
        assert!(
            resolve("nope", None)
                .unwrap_err()
                .message
                .contains("claude")
        );
    }
}
