# Which terminal library the core parses screens with

2026-11-12. Decided for phase 3, step 3.

The core needs a parsed screen for two things: `terminal.read` (the screen and
some history as text, without attaching) and the first paint of an attach (the
bytes that redraw the current screen in a viewer's own terminal). It must also
hand over the OSC 7501 status reports and window titles programs print, and
survive what real agents draw (Claude Code and Codex: full-screen redraws, the
alternate screen, wide characters, 256 colours and true colour, bracketed paste,
mouse modes, synchronized output).

The holder never parses: it keeps raw bytes, so the choice lives only in the
core and can be changed without touching running holders.

| Library                       | Pure Rust | First-paint bytes            | OSC hook                | Notes                                                                                                                                                       |
| ----------------------------- | --------- | ---------------------------- | ----------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Ghostty's `libghostty-vt`     | no (Zig)  | yes                          | yes, 7501 built in      | What herdr-core vendors. The most faithful parser, but needs a Zig toolchain and an FFI layer, and this workspace denies `unsafe_code`.                       |
| `alacritty_terminal` 0.26     | yes       | no: write a serializer       | through its event proxy | Robust (Alacritty, Zed). Brings its own PTY and event loop we would not use; turning its grid back into bytes is ours to write and keep right.                |
| `vt100` 0.18                  | yes       | yes: `state_formatted()`     | `Callbacks::unhandled_osc`, `set_window_title` | Small, MIT, no dependencies beyond `vte`. Scrollback, alternate screen, input modes (keypad, cursor keys, bracketed paste, mouse) are in its repaint. |
| `avt` 0.20 (asciinema)        | yes       | yes: `dump()`                | no                      | Small and well tested on recordings, but no hook for OSC sequences, so 7501 would need a second parser over the same bytes.                                 |
| `termwiz` / `wezterm-term`    | yes       | partly                       | yes                     | `wezterm-term` is not published on crates.io; `termwiz` alone is a toolkit, not a screen model.                                                             |

**Picked: `vt100`.** It is the only pure-Rust option that both rebuilds the
screen as bytes and exposes unhandled OSC sequences, which is exactly the pair
of things the core needs. No Zig, no `unsafe`, about 6,000 lines.

What it does not do, and why that is acceptable for now:

- **Kitty keyboard protocol and synchronized output (mode 2026)** are not
  modelled. Attached viewers get the program's raw bytes, so the program's
  own requests still reach the viewer's terminal; only a first paint taken in
  the middle of a synchronized update can show a half-drawn frame, and the
  next update repaints it.
- **Hyperlinks (OSC 8), images (sixel, kitty graphics) and the cursor shape**
  are not in a repaint. Text, colours, attributes, cursor position and input
  modes are.
- **Focus reporting (mode 1004)** is not tracked by `vt100`; the core watches
  for `CSI ? 1004 h/l` through the unhandled-CSI callback itself.

If a real agent turns out to draw something `vt100` gets wrong, the screen
model is one file (`crates/terminals/src/screen.rs`) and can be swapped for
`alacritty_terminal` plus a serializer without changing the holder or the API.

Not verified: a recorded Claude Code or Codex session replayed through
`vt100` and compared with a real terminal. The tests here use `/bin/sh`,
`printf` and scripted escape sequences.
