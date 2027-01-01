# Follow-ups

What a session needs its person to do gets lost in the chat. A follow-up is
something the person must do themselves, tied to the session (or run) that
filed it. An agent's own remaining steps are not follow-ups. It belongs to its person and stays current while
that session keeps working.

## Where it lives

Follow-ups are **machine-database records, not a collection.** Decision 3
of `2026-12-06-linear-parity.md` keeps personal records off the line:
notifications, favourites and reminders live in the machine database. A
follow-up is the same kind of record: it belongs to one person, and the
sessions and runs it points at exist only on this machine. Putting it on a
project's line would put one person's scratch list into the team's history,
and many follow-ups have no project at all. When one becomes team work, it
is **promoted** into a task, and the task goes on the line.

## The record

Table `followups` (migration `followup/0001-followups`):

| Field | Meaning |
| --- | --- |
| `id` | `f-<8 hex>` |
| `title`, `body` | One line, plus optional Markdown |
| `owner` | The person (`human:<user>`). A session files for its operator |
| `session`, `run` | Where it came from. A session's follow-up takes the session's run too, when it has one |
| `createdBy` | `session:<id>` or the person's actor. An agent session reaches only the follow-ups it created |
| `origin` | `agent` (filed with the tool), `captured` (pulled from a final message) or `person` |
| `state` | `open`, `done`, `dropped` or `snoozed` (with `snoozedUntilMs`). A snooze that has ended reads as `open` |
| `project`, `task` | Optional link to a task. `promote` sets it |
| `createdMs`, `updatedMs` | |

Captured items carry a `key` (the title, normalised), unique per session,
so the same list said again at the end of every turn is filed once.

## Methods

All are on the session tier except `promote`, which is the person's alone.
Under the 2026-12-01 decision agents ask for tasks through the Overseer, and
the Overseer creates them with `overseer.createTask`, which asks its person
unless granted. A promote open to the Overseer would skip that consent, so
the Overseer ties a follow-up to the task it made with `followup.set`.

- `followup.add {title, body?, session?, run?, project?, task?}`
- `followup.list {session?, run?, states?, all?}`: open and snoozed items
  by default, newest first, with an `open` count. A session lists only its
  own.
- `followup.set {id, title?, body?, state?, snoozedUntilMs?, project?, task?}`
- `followup.done {id}`
- `followup.promote {id, project, status?, priority?}`: creates the task
  with `task.create`, links it, and marks the follow-up done.
- `followup.capture {text, session?}`: pulls follow-ups out of a final
  message (below).

Event: `followup.changed {id, followup}` on every change, so the app
updates its list and the sidebar count live.

MCP tools: `followup_add`, `followup_list`, `followup_set`, `followup_done`.

## Nothing depends on the agent remembering

Two paths file follow-ups from a session's final message without the agent
calling anything:

1. **Agent sessions:** the `Stop` hook (`dispatch-core mcp hook claude-code
   Stop`) already runs at every turn end. It reads the final message, from
   `last_assistant_message` or else the transcript, and calls
   `followup.capture` before saying anything about mail.
2. **Runs:** the Overseer's two-second sweep reads run log `result`
   entries it has not seen (a rowid watermark) and captures from each, for
   the run's work session.

`followups::extract` is pure: it finds a heading addressed to the person,
like *For you*, *Needs you* or *You need to*, and takes the list items
under it, up to the next heading or the end of the list. Checked items
(`- [x]`) are not taken, nor is an item that does not open with an action
or that points at the message around it ("the test above"). Missing one
beats filing noise: `followup.add` is the main way.

Headings like *Left to do*, *Next steps* and *TODO* are the agent's own
work and file nothing. What a run left is in its outcome instead
(`run.outcome`'s `unfinished`, from the last turn that said).

## App

A **Follow-ups** panel lists open items grouped by session, each group
showing the session's live state. Each row can be marked done, snoozed (to
tomorrow), promoted to a task or opened in its session. The sidebar shows
the open count. The Sessions and Run panels show that session's own
follow-ups.

## Not now

- Closing a captured item when a later turn's list leaves it out. A list
  that gets shorter can mean the work is done, or only that the agent
  summarised more tightly; the person closes it.
- Syncing follow-ups to the person's other machines through `machine.*`.
  The record is ready for it, since ids are global and the record has an
  `updatedMs`.
