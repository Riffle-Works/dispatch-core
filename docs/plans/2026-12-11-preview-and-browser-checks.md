# Previews and browser checks

Verify steps alone cannot show that a visible change works. A project with a
`preview` gets one more check after them. The core serves the run's worktree,
the agent writes browser steps for its change, and the core runs those steps
and keeps their screenshots. The run's pull request shows the screenshots,
with a before and after when the base can be served too.

## Config

```yaml
preview:
  command: pnpm install && pnpm dev --host {host} --port {port}   # run in the worktree
  url: http://127.0.0.1:{port}/                     # where it serves
  ready: http://127.0.0.1:{port}/health             # optional; `url` when unset
```

`{port}` in any of the three is one free port that the core picks per
preview. The command also gets it as `$PORT`, so each run of a project has
its own preview. A preview is for this machine alone. Its URLs must be
loopback (`127.0.0.1`, `localhost` or `[::1]`), and the command gets
`{host}` and `$HOST` as `127.0.0.1`. `ready` is polled until it answers HTTP with a status below
500, for at most 3 minutes, or until the preview exits.

## The flow

1. **Checks pass.** If `preview` is set, the run goes to `browsing`
   (`Action::Preview`) and not straight to review or a pull request.
2. **Preview.** The core stops any earlier preview of the run. It starts the
   command in the worktree, in a terminal that observers prepare nothing for,
   so no session token is minted (the preview never calls the core). The
   command runs under `env -i` with the same scrubbed environment as the
   browser runner (`runner::clean_env`): only `PATH`, the locale and what
   Windows needs, a scratch `HOME`/`TMPDIR` under the run's assets, plus
   `HOST=127.0.0.1` and `PORT`. The core waits for `ready`, then tries the
   port on this machine's other addresses. A preview that answers there is
   served beyond this machine, and is stopped and refused. If the preview
   does not come up or is refused, check `preview` fails and the run goes to
   `checks-failed`, and no URL is published. If it comes up, `run.preview`
   holds its `url`, its terminal, its start time and the head it serves.
   The URL is shown on the run only, never in a task comment: comments sync
   to trackers such as Linear.
3. **Browser turn** (phase `browse`). The agent is resumed once and
   writes data, never code: a JSON step list in `.dispatch/browser.json`
   (kept out of git through the repository's `info/exclude`). A step is one
   of `{goto: path}`, `{click: selector}`, `{fill: selector, text}`,
   `{press: key}`, `{waitFor: selector}`, `{expectText: selector, text}`
   and `{shot: name}`. A `goto` is a path on the preview (`/settings?tab=2`)
   and never a URL, so `file:`, another site and another local port cannot
   be named. A shot name uses letters, digits, `-` and `_`. A list has at
   most 100 steps and 12 shots (`runner::browser_steps`).
4. **The core runs the steps** (`Action::Browse`). First it checks that the
   browser turn left the head that the checks passed on
   (`run.preview.head`). A turn that committed fails the checks, so nothing
   unchecked reaches the pull request. The step list must be a regular file
   inside the worktree's `.dispatch/`, not a link. It is read and checked
   once, and the same checked steps run on the base. The core never runs
   agent code. It drives the browser with its own runner
   (`browser_runner.mjs`, compiled into the core and written to a scratch
   folder for each run), which gets only the checked plan. The runner starts:
   - with the real `node` binary (found once with `node -p
     process.execPath`, because version-manager shims need the real home);
   - with a scrubbed environment: only `PATH`, the locale and what Windows
     needs, a scratch `HOME`/`TMPDIR`, and `PLAYWRIGHT_BROWSERS_PATH`
     pointing at the installed browsers, so no `DISPATCH_*` token and no
     credential;
   - with Playwright loaded from the project's own checkout, not the agent's
     worktree.

   Inside the browser, nothing but the preview is reachable, three ways
   over. A route handler aborts every request whose origin is not the
   preview's (other sites, other local ports, `file:`). `routeWebSocket`
   closes every WebSocket to another host. Chromium sends every connection
   except the preview's host:port through a proxy that does not exist
   (`--proxy-bypass-list=<-loopback>;host:port`), so whatever the route
   misses goes nowhere. WebRTC is limited to proxied traffic. A step that
   leaves the preview fails. A failing step fails check `browser` with
   the step and its error (`step 2 (click `#save`) failed: …`), the same
   way as a failed verify step, and the send-back path is unchanged.
5. **Before.** On a pass that saved screenshots, the core checks out the
   run's base commit in a scratch worktree. If that commit's config also has
   a `preview`, the core serves it and runs the same checked steps with the
   same runner. A failure here is logged and never fails the run.
6. **Assets.** What lands in the shots folder is still checked
   (`runner::shot_file`). A screenshot is a regular file (never a link)
   directly in that folder, at most 5 MiB, whose first bytes say PNG, JPEG
   or WebP, at most 12 per side. Each refused file is logged with the
   reason. Before the push, each shot is read and checked again, and the
   checked bytes are pushed (`hash-object --stdin`), not the path. The
   screenshots are kept under the core's `assets/<run>/{after,before}/` and
   listed in `run.shots`. With a GitHub connection, they are pushed as one
   commit to the branch `dispatch-shots/<run>`, built with git plumbing so no
   worktree changes. Each shot gets a `blob/<sha>/…?raw=true` URL.
7. **Pull request.** The description gets a **Screenshots** section, a
   before/after table when there is a before.
8. **Stop.** The preview stops when the run's next checks start, when the
   run lands or its pull request closes, and when the run is released
   (failed or stopped).

## Tests

- `runner/tests/model.rs`
  `passed_checks_with_a_preview_go_to_the_browser_before_review_or_pull_request`:
  the state machine.
- `runner::preview` tests: the config, `{port}` and `{host}`, URL and status
  parsing, readiness against a live and a gone server. Preview URLs must be
  loopback. A server bound to every address is exposed, and one on
  loopback is not.
- `runner::clean_env` and `runner::preview_serve` tests: only paths and the
  locale are kept, and the command runs under `env -i` with exactly that.
- `runner::browser_steps` tests: a step list is read. A goto off the
  preview (another site, another port, `//host`, `javascript:`) is refused,
  as is a `file:` URL. Malformed lists are refused, naming the step. The
  plan puts every goto on the preview, and the runner's verdict names the
  failed step.
- `runner::browser` tests: a step list that is a link is never read; the
  runner gets no token and a scratch home; the prompt, the PR section and
  `info/exclude`.
- `runner::shot_file` tests: only real images are kept. A link to a secret
  (or to an image elsewhere) is refused, as is a file that is too big, too
  many files, or a name with a path. A shot swapped for a link after it was
  collected is refused and nothing is pushed.
- `it runs::preview`: end to end with a stand-in `node` that acts out the
  runner's plan and records the environment it was given, and Python's HTTP
  server as the preview:
  - a step list runs, its shots land before and after in the PR, the runner
    gets no `DISPATCH_*` variable and a scratch home, a planted link to a
    secret is refused and never pushed, and the preview stops on landing;
  - a bad selector fails check `browser`, naming the step;
  - a goto to another port and one to `file:` are refused before any runner
    starts;
  - a browser turn that commits fails the checks;
  - the preview's own environment (written by its command) holds no
    `DISPATCH_*` variable, has a scratch home and `HOST=127.0.0.1`, its
    session row in the test core has no token, and the task never carries
    the preview URL;
  - a preview bound to `0.0.0.0` is refused before any browser runs.
- By hand, against a real Playwright (1.49.1) and Chromium: the runner ran a
  step list and saved a real PNG. A bad selector failed step 1. Off-origin
  and `file:` gotos were refused even when given to the runner directly. A
  click to another port failed as leaving the preview. The page's own
  fetch, image and WebSocket to another local port never reached that
  server, both with the full runner and with its route handlers removed
  (the proxy alone), while its WebSocket and fetch to the preview did.
