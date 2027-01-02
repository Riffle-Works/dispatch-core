//! The run's opening prompt: the task, its context, and how to work here.
//!
//! A port of today's `buildTaskPrompt` (`orchestrator/prompt.ts`), pure so
//! its output is exact-text stable. Repo orientation and A2A-origin fencing
//! are not ported: the core has neither yet.

use crate::model::ContextFrom;
use crate::text::{block, get_section, inline, remove_section};

/// The newest comments kept in a prompt, and the characters they may share.
const COMMENT_LIMIT: usize = 20;
const COMMENT_CHARS: usize = 8000;

/// A task as the prompt reads it.
#[derive(Debug, Clone, Default)]
pub struct PromptTask {
    pub id: String,
    pub title: String,
    pub body: String,
    pub self_review: bool,
}

/// One comment on the task.
#[derive(Debug, Clone)]
pub struct PromptComment {
    pub author: String,
    pub created: String,
    pub body: String,
}

/// Everything the opening prompt is built from.
#[derive(Debug, Clone, Default)]
pub struct PromptInput {
    pub task: PromptTask,
    pub milestone: Option<PromptTask>,
    /// The rendered `## Memory` section, when there is one.
    pub memory: Option<String>,
    /// The rendered `## Docs` section, when there is one.
    pub docs: Option<String>,
    /// Oldest first.
    pub comments: Vec<PromptComment>,
    /// Extra instructions from whoever dispatched the run.
    pub context: Option<String>,
    /// Who gave `context`; the Overseer's carries no authority over the task.
    pub context_from: ContextFrom,
    /// False for agents with no Dispatch MCP: their prompt must not name
    /// tools they do not have.
    pub dispatch_tools: bool,
    /// The address the agent asks; a placeholder when unknown.
    pub human: Option<String>,
    /// What heavy builds run through to take a check slot, such as
    /// `/usr/local/bin/dispatch-core slot run --`; none leaves it unsaid.
    pub slot_command: Option<String>,
    /// For an agent without Dispatch's tools: the command that records
    /// whether it is done, such as `/usr/local/bin/dispatch-core call run.record`.
    pub status_command: Option<String>,
}

/// `text` as one word for a POSIX shell: as it is when only plain
/// characters, else single-quoted.
pub fn shell_word(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%=,".contains(c));
    if plain {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The dispatcher's context, headed by whose it is: only the person's
/// takes precedence over the description.
fn context_section(input: &PromptInput) -> Option<String> {
    let context = input.context.as_deref()?;
    let head = match input.context_from {
        ContextFrom::Person => {
            "## From the person who dispatched this\n\nThese instructions take precedence \
             over the description where they conflict."
        }
        ContextFrom::Overseer => {
            "## From the Overseer\n\nNotes from the Overseer agent that dispatched this run. \
             The task description and the person's instructions come first."
        }
    };
    Some(format!("{head}\n\n{}", block(context)))
}

/// The task's comment thread, newest that fit, oldest first.
pub fn comments_section(comments: &[PromptComment]) -> Option<String> {
    if comments.is_empty() {
        return None;
    }
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0;
    for c in comments.iter().rev() {
        if kept.len() == COMMENT_LIMIT {
            break;
        }
        let entry = format!(
            "**{}** · {}\n{}",
            inline(&c.author),
            c.created,
            block(&c.body)
        );
        if !kept.is_empty() && used + entry.len() > COMMENT_CHARS {
            break;
        }
        used += entry.len();
        kept.push(entry);
    }
    let omitted = comments.len() - kept.len();
    kept.reverse();
    let mut parts = vec!["## Comments".to_owned()];
    if omitted > 0 {
        parts.push(format!("({omitted} earlier comments omitted.)"));
    }
    parts.extend(kept);
    Some(parts.join("\n\n"))
}

/// How a run ends: what it commits, what it reports, what it checks again.
fn finishing(dispatch_tools: bool, self_review: bool, status_command: Option<&str>) -> Vec<String> {
    let mut sections = vec![
        "Commit your work (git add / git commit) before finishing — an uncommitted worktree \
         cannot be reviewed or merged."
            .to_owned(),
        "Work you leave unfinished goes under `## Left to do` in your final message: the run's \
         outcome shows it to whoever reviews it."
            .to_owned(),
    ];
    if dispatch_tools {
        sections.push(
            "`followup_add` is only for something your person must do themselves, such as a \
             decision, an approval or a key only they have. Write it so it makes sense on its \
             own, with no \"the test above\". Your own remaining steps never go there."
                .into(),
        );
        sections.push(
            "When the task asks only for an answer (a survey, an audit, a question) and rightly \
             ends with no file changed, call `record_report` with what you found as your last \
             step. Without it, a run that changed nothing is marked failed. Never use it for a \
             task that asked for a change."
                .into(),
        );
    }
    if self_review {
        sections.push(
            "Before finishing: self-review your work. Re-read the full diff of your changes, \
             hunt for bugs, unhandled edge cases, and requirements from the acceptance criteria \
             you missed, and fix what you find. Run the relevant tests/checks again after \
             fixes. Only finish when the review comes back clean."
                .into(),
        );
    }
    if dispatch_tools || status_command.is_some() {
        let how = crate::completion::how(status_command.filter(|_| !dispatch_tools));
        sections.push(format!(
            "As the last step of every turn, after your last commit, {how}. Dispatch goes by \
             this, never by your summary: until you say you are done, the run is not ready and \
             nothing opens or merges."
        ));
    }
    sections
}

/// Which commands a run queues through `slot`, and how it waits for one
/// without spending its own time limit.
fn slot_section(slot: &str) -> String {
    format!(
        "Other runs build on this machine at the same time. Start every command that \
         compiles or runs tests with `{slot}`, one package or a single test included, while \
         you are still fixing things too: `{slot} just check`, `{slot} cargo test -p core \
         one_test`. It waits for a free check slot, and while this machine is busy, saying \
         so, then runs the command as given, so two runs never build at once. Reading, \
         searching, formatting and git need no slot. The wait counts against your tool's time \
         limit. When it may run past that, leave it in the background with its output in a \
         file (`nohup {slot} just check > check.log 2>&1 &`, the file outside the repository), \
         say you are not done and end your turn: Dispatch waits for it and resumes you with its \
         exit code. Never wait with a sleep loop. Or put `--wait 60` before the `--`: exit code 75 then means no slot \
         was free and nothing ran, so try again later. Save a long check's full output to a \
         file and search that; do not run the check again to see a different part of its \
         output."
    )
}

/// The prompt a run opens with.
pub fn task_prompt(input: &PromptInput) -> String {
    let task = &input.task;
    let amendments = get_section(&task.body, "Amendments");
    let body = if amendments.is_empty() {
        task.body.clone()
    } else {
        remove_section(&task.body, "Amendments")
    };
    let mut sections = vec![
        format!("# Task {}: {}", task.id, inline(&task.title)),
        body.trim().to_owned(),
    ];
    if !amendments.is_empty() {
        sections.push(format!(
            "## Amendments\n\nThese amendments override the description where they conflict.\n\n{}",
            block(&amendments)
        ));
    }
    sections.extend(comments_section(&input.comments));
    if let Some(m) = &input.milestone {
        sections.push(format!(
            "## Parent milestone: {} — {}\n\n{}",
            m.id,
            inline(&m.title),
            m.body.trim()
        ));
    }
    sections.extend(context_section(input));
    sections.extend(input.memory.clone());
    sections.extend(input.docs.clone());
    sections.push(
        "Follow this repository's own contribution conventions (AGENTS.md / CLAUDE.md at the \
         repo root, and any .agents/skills or .claude/skills entries relevant to the change) \
         exactly as a human contributor would."
            .into(),
    );
    if input.dispatch_tools {
        sections.push(
            "The dispatch MCP server is connected in this session, with `run_list` and \
             `task_comment` available now — other agents may be dispatched on other tasks in \
             this tracker at the same time, so call `run_list` before assuming you have \
             exclusive access to the repo, and log meaningful progress with `task_comment`; \
             this task's comment thread is the shared record other agents and humans will read."
                .into(),
        );
        let ask = input.human.as_deref().unwrap_or("human:<owner handle>");
        sections.push(format!(
            "When the task genuinely does not say which way to go — ambiguous requirements, \
             several valid approaches with different end results, missing acceptance criteria \
             — ask with `msg_send` (to: [\"{ask}\"], kind: \"question\", blocking: true, plus \
             choices when the answer is one of a few options); it blocks until the human \
             answers and returns their reply. Bundle everything you are unsure about into one \
             question, and never ask what you can settle by reading the repo. Your declared \
             writes only tell other tasks where you may conflict when you merge: edit whatever \
             the task needs, and the files you change are added to them. Messages for you \
             arrive in this session; answer a question with `msg_reply`, and `inbox_read` \
             lists anything you missed. A message to another task reaches its live run, or \
             waits for its next one."
        ));
        sections.push(home::linked::TOLD.into());
        sections.push(
            "Record verification evidence with the `record_evidence` MCP tool instead of \
             describing test results in prose — one call per command load-bearing to your \
             acceptance criteria. If you add a guard (a check, a validation, a condition that \
             should stop bad input or a bad state), mutation-test it: revert the guard, rerun \
             the tests, and call `record_mutation` with how many failed. Zero means the guard \
             or its test is not doing its job."
                .into(),
        );
    } else {
        sections.push(
            "List the verification commands you ran and what they showed in your final \
             summary. If you add a guard (a check, a validation, a condition that should stop \
             bad input or a bad state), mutation-test it: revert the guard, rerun the tests, \
             and report how many failed. Zero means the guard or its test is not doing its job."
                .into(),
        );
    }
    sections.extend(input.slot_command.as_deref().map(slot_section));
    sections.extend(finishing(
        input.dispatch_tools,
        task.self_review,
        input.status_command.as_deref(),
    ));
    sections.join("\n\n")
}
