# The Dispatch core API

`dispatch.openrpc.json` is the whole API, generated from the method table by
`just generate`. `released.openrpc.json` is the API as last released; a test
fails on any change that would break a client of it (see "Only grows").

## Connecting

The core speaks [JSON-RPC 2.0](https://www.jsonrpc.org/specification), one
message per line, with params by name.

| Binding   | How                                                                                   |
| --------- | ------------------------------------------------------------------------------------- |
| Socket    | `~/.local/share/dispatch/core/<session>/core.sock`, in a directory only your user can read |
| stdio     | `dispatch-core connect` (starts the core if needed); `ssh box dispatch-core connect`   |
| WebSocket | One message per text frame. A library for the server; the core does not open one yet |

```text
→ {"jsonrpc":"2.0","id":1,"method":"project.list","params":{}}
← {"jsonrpc":"2.0","id":1,"result":{"projects":[]}}
```

**Plain mode.** A line that does not start with `{` is a method name and,
optionally, its params as JSON: `project.list` or `project.add {"path":"/src/app"}`.
The core numbers these requests 1, 2, 3… per connection.

Unknown fields in params are refused, so a misspelled input is an error, not a
silent no-op.

## Errors

Every error carries a stable `kind` and a `hint`:

```json
{
  "code": -32001,
  "message": "no project `api`",
  "data": { "kind": "not_found", "hint": "Run `dispatch-core project list`." }
}
```

| Kind               | Code   | CLI exit | Means                                               |
| ------------------ | ------ | -------- | --------------------------------------------------- |
| `parse`            | -32700 | 65       | The message was not JSON                            |
| `invalid_request`  | -32600 | 65       | JSON, but not a JSON-RPC 2.0 request                |
| `method_not_found` | -32601 | 64       | No method has that name                             |
| `invalid_params`   | -32602 | 64       | The params do not fit, or a value was refused       |
| `not_found`        | -32001 | 66       | The thing named does not exist                      |
| `conflict`         | -32002 | 73       | The change clashes with what exists                 |
| `unavailable`      | -32003 | 69       | No core could be reached, or it cannot do this here |
| `incompatible`     | -32004 | 78       | The state on disk was written by a newer build      |
| `internal`         | -32603 | 70       | A bug or an IO failure; see `dispatch-core core logs` |

## Events

`events.subscribe` answers with a snapshot and the `seq` of the last event it
includes. Then the core sends notifications on the same connection:

| Notification | Params                         | Means                                                    |
| ------------ | ------------------------------ | -------------------------------------------------------- |
| `event`      | `seq`, `type`, `atMs`, fields  | The next change. `seq` is always the last one plus one   |
| `heartbeat`  | `seq`                          | Nothing happened for a while; the connection is alive    |
| `missed`     | `seq`, the last event sent     | You fell too far behind. Subscribe again for a snapshot |

```text
→ {"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{}}
← {"jsonrpc":"2.0","id":1,"result":{"seq":4,"projects":[…]}}
← {"jsonrpc":"2.0","method":"event","params":{"seq":5,"type":"project.added","atMs":…,"project":{…}}}
← {"jsonrpc":"2.0","method":"heartbeat","params":{"seq":5}}
```

To keep a copy in step with the core: take the snapshot, then apply each
event in order. Each event's way of changing the snapshot is below; later
phases add rows, never a second mechanism.

<!-- events:start -->
| Event | Fields | Apply to the snapshot |
| --- | --- | --- |
| `board.reset` | `project` | Drop every task and claim of `project`, then subscribe again for a fresh snapshot. |
| `browser.asked` | `ask`, `session` | Nothing in the snapshot changes. |
| `channel.changed` | `channel` | Replace the channel whose `name` matches with `channel`, or append it. |
| `chat.importsChanged` | `chats` | Nothing in the snapshot changes; `chat.imported` has them. |
| `claim.granted` | `project`, `claim`, `overlaps` | Put `claim` in `claims`, replacing any for {project, claim.task}. |
| `claim.released` | `project`, `task`, `holder`, `reason`, `rev` | Remove the claim for {project, task} from `claims`. |
| `collection.changed` | `project`, `kind`, `id`, `item` | Replace the item {project, kind, id} in `collections` with `item`; drop it when `item.removed`. |
| `connection.changed` | `connection` | Show `connection` as it is now; one `asked` waits on the person. |
| `delivery.changed` | `delivery` | Replace the delivery whose `id` matches, if you keep it. |
| `doc.changed` | `doc` | Replace the doc {doc.project, doc.id} in `docs` with `doc`, or add it. |
| `doc.removed` | `project`, `id` | Remove the doc {project, id} from `docs`. |
| `followup.changed` | `id`, `followup` | Replace the element of `followups` with this `id` by `followup`, or append it. |
| `home.moved` | `project`, `home`, `rev` | Nothing to apply to tasks; the project is now sequenced by `home.machine`. |
| `lead.changed` | `project`, `lead`, `rev` | Nothing to apply to tasks; `lead.core`'s Overseer now acts for everyone. |
| `linear.import.progress` | `project`, `phase`, `done`, `total`, `errors`, `errorCount`, `paused`, `cancelling`, `startedAtMs`, `updatedAtMs`, `finishedAtMs` | Replace what you show for `project`'s import with this. |
| `link.refused` | `project`, `task`, `cid`, `note` | Nothing to apply; tell the person. A board.reset follows. |
| `machine.status` | `busy`, `why`, `waiting`, `watching`, `sinceMs`, `sample`, `pace` | Replace the machine's status with these fields. |
| `memory.changed` | `project`, `entry` | Replace the entry with `entry.id` in `memory`, or add it. |
| `memory.proposal` | `project`, `proposal` | Nothing in the snapshot; `memory.proposals` lists the open ones. |
| `message.sent` | `message`, `deliveries`, `urgentRefused` | Mail is not in the snapshot: read it with `message.inbox` and `message.thread`. |
| `notification.changed` | `person`, `project`, `id` | Read the person's inbox again with `notification.list`. |
| `notification.desktop` | `person`, `notifications` | Show each as an OS notification; nothing in the snapshot changes. |
| `notification.phone` | `person`, `notifications` | Push each to the phone; nothing in the snapshot changes. |
| `overseer.action` | `action` | Replace the action you hold with `action`. |
| `overseer.changed` | `conversation` | Replace the conversation you hold with `conversation`. |
| `overseer.flagged` | `item` | Show `item.todo` to the person; `overseer.answer` takes `item.item`. |
| `overseer.line` | `conversation`, `line` | Append `line` to the conversation's lines. |
| `overseer.reported` | `report` | Show `report` to the person; each is sent once. |
| `overseer.request` | `request` | Replace the request you hold with `request`. |
| `overseer.typing` | `conversation`, `text` | Show `text` as the conversation's reply in progress, replacing the last one; drop it when an assistant line arrives, the conversation stops thinking, or `text` is empty. |
| `personal.changed` | `kind`, `id`, `value`, `updatedMs`, `removed` | Replace the record {kind, id}; drop it when `removed`. |
| `project.added` | `project` | Append `project` to `projects`. |
| `project.changed` | `project` | Replace the project whose `id` matches in `projects`. |
| `project.removed` | `id` | Remove the project whose `id` matches from `projects`. |
| `run.changed` | `run` | Replace the run whose `id` matches with `run`. |
| `run.entry` | `run`, `entry` | Nothing to apply to `runs`; follow a log with `run.log`. |
| `run.security` | `run`, `project`, `task`, `security` | Replace `security` on the run whose `id` is `run`. |
| `run.started` | `run` | Append `run` to `runs`. |
| `session.changed` | `session` | Replace the session whose `id` matches with `session`. |
| `session.fileShared` | `session`, `file` | Nothing in the snapshot changes; `session.files` has it. |
| `session.planChanged` | `session`, `steps`, `updatedAtMs` | Nothing in the snapshot changes; this is the whole list, as `session.plan` has it. |
| `session.removed` | `id` | Remove the session whose `id` matches from `sessions`. |
| `session.started` | `session` | Append `session` to `sessions`. |
| `session.teammate` | `id`, `session` | Replace the session whose `id` matches with `session`, or append `session` when none does. Without `session`, remove the session whose `id` matches from `sessions`. |
| `sync.role` | `project`, `syncer`, `rev` | Set the project's syncer to `syncer`. |
| `task.appended` | `project`, `id`, `record` | Append `record` to the records of task {project, id}. |
| `task.changed` | `project`, `id`, `rev`, `actor`, `key`, `fields` | Set each of `fields` on task {project, id}, each at rev `rev`. |
| `task.created` | `project`, `id`, `rev`, `actor`, `key`, `fields` | Add a task {project, id} with `fields`, each at rev `rev`. |
| `task.removed` | `project`, `id`, `rev` | Remove task {project, id}. |
| `team.departure` | `team`, `device`, `name`, `why`, `atMs`, `state` | When `asked`, ask the person: approve with `team depart --choice approve` to remove it from the team's key, or deny to keep it. |
| `terminal.changed` | `terminal` | Replace the terminal whose `id` matches with `terminal`. |
| `terminal.ended` | `terminal` | Replace the terminal whose `id` matches with `terminal`. |
| `terminal.removed` | `id` | Remove the terminal whose `id` matches from `terminals`. |
| `terminal.started` | `terminal` | Append `terminal` to `terminals`. |
| `watch.changed` | `watch` | Replace the element of `watches` whose `id` matches `watch.id`, or append it; remove it once its `state` is `ended`. |
| `watch.fired` | `watch`, `text`, `atMs` | Replace the element of `watches` whose `id` matches `watch.id`; show `text` as what it saw. |
<!-- events:end -->

## Only grows

A client written against a release keeps working against every later build.
`kernel::compat` checks the current schema against `released.openrpc.json`:

- Inputs may only accept more. No removed params, no newly required params or
  fields, no narrowed types or enums.
- Outputs may only promise more. No removed fields, no field that may now be
  missing or `null`, no new types. An output enum may gain values: **clients
  must tolerate words they do not know.**
- No removed methods, events or error kinds; codes and exit codes never change.

When a release ships, copy `dispatch.openrpc.json` over `released.openrpc.json`.
