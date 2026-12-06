# Design proposal: move Zed's terminal emulation to Winter

- Status: Draft for review
- Date: 2026-12-06
- Scope: `crates/terminal`, `crates/terminal_view`, with small additive changes proposed to
  `sdgoij/winter`
- Related: Winter ADR 018 (layering), 036 (`Control`/`Connection`), 080 (shells are crates),
  082 (embedding surface), 083 (frame server); Zed `AGENTS.md` (GPUI, Rust guidelines)

## Summary

Replace the terminal **emulator** in `crates/terminal` — the VT parser, screen buffer, dispatch,
input encoding, selection, search, links and marks — with the corresponding crates from
[Winter](https://github.com/sdgoij/winter). Keep everything Zed adds around the emulator:

- the editor-facing work: shell selection, WSL, SSH/remote, tasks, headless eval, env vars,
  activation scripts, serialization;
- GPUI painting in `crates/terminal_view` (the editor's own font stack, ligatures, fallbacks,
  theme, accessibility);
- the terminal panel, tabs, breadcrumbs, keybindings and settings.

The pty and child process were originally kept in Zed. They now live in Winter's
`Session`/ConPTY as well (see "Process ownership lives in Winter").

The recommended integration is Winter's **grid snapshot**, not Winter's software renderer:
Zed continues to paint cells with GPUI, but the cells, attributes, cursor, selection, search
hits, links and marks come from Winter.

This needs one meaningful addition to Winter's embedding surface: a renderer-free
`winter::embed::Engine` that composes `Control` + `View` + `grid` and exposes state
accessors/events, with `Surface` becoming `Engine + renderer`. The change is additive and
default features keep the three existing shells compiling unchanged. If upstream will not take
it, the fallback is a small fork; the core `term`, `buffer`, `vt`, `adapter`, `types` and
`utils` crates are unaffected either way.

## Status

The emulator swap is complete on `feature/winter`: `alacritty_terminal` is gone, `winter_backend`
projects `grid::Screen` into Zed's `Content`, and Winter's `Session` owns the pty and the child
process. The feature flag and shadow mode described in earlier drafts no longer exist.

Implemented:

- `winter::embed::Engine` and the renderer-free accessors (Appendix D, PRs 1–7).
- Projection of cells, attributes, cursor, modes, selection, scroll, links and search into the
  existing `Content`; `terminal_view` is unchanged apart from reading Zed's own cell type.
- `Session` spawns the client and carries the working directory and environment (`PtyCommand`),
  and exposes the child's process id/handle for Zed's `PtyProcessInfo`.
- Exit reporting comes from `TerminalEvent::Exited`. `Session` wakes the host when the child
  exits because ConPTY never closes its output pipe (see "Exit reporting").
- Zed's own cell type, replacing the borrowed `alacritty_terminal::term::cell::Cell`; OSC 8
  hyperlinks are carried on the projected cell again.

Remaining: the items in Appendix E.9, and a mainline proposal once the fork has more soak time.

## Why

`crates/terminal/src/terminal.rs` was 6,538 lines and `alacritty.rs` was 1,262 lines of adapter
around a pinned fork of `alacritty_terminal`
(`Cargo.toml`: `git = "https://github.com/zed-industries/alacritty"`). The adapter layer
(`terminal.rs` plus `alacritty.rs`) carried a large amount of Zed-specific behaviour because
the emulator does not provide it directly: selection phases, vi mode, search ranges, hyperlink
lookup and the `Content` projection that `terminal_view` consumes.

Winter is a Rust port of the Windows Terminal adapter: same parser states, DEC modes,
dispatch rules and buffer semantics, written once and shared by native shells. Its stated goal
is behavioural parity with Windows Terminal. It already ships:

- a VT parser (`vt`), text buffer with scrollback, marks, search and image bands (`buffer`);
- the Windows Terminal dispatch state, page manager, sixel and kitty graphics (`adapter`);
- the parser-to-dispatch loop and input encoders (`term`);
- selection and scrolling (`winter::view`), a toolkit-free screen snapshot (`winter::grid`);
- a backend trait and a pty-less byte queue (`winter::term_connection`);
- a conformance suite under `crates/term/tests/conformance`.

Consolidating on Winter gives Zed a maintained, tested emulator instead of a fork, and gives
Winter an editor host that exercises the API in a second, very different renderer.

## Goals and non-goals

Goals:

1. One emulator implementation in the tree, with no behavioural regression in user-visible
   terminal features.
2. Keep GPUI's text rendering: font family/size from Zed settings, ligatures, fallbacks,
   contrast correction and theme.
3. Keep Zed's process layer: local shells, WSL, custom commands, remote collab terminals,
   task terminals, headless eval and persisted panes.
4. Land incrementally and reversibly: the backend seam and differential harness proved
   equivalence before the default flipped. The flag and the old backend have since been removed.
5. Leave the door open to Winter's pty/conhost layer later, without making it a prerequisite.

Non-goals:

1. Adopting Winter's WinUI/AppKit/GTK shells, tab strips, settings file or command palette.
2. Replacing GPUI, `terminal_view`, `TerminalPanel`, the scrollbar or the keybinding system.
3. Adding bidi, new image protocols or new terminal features beyond parity in this project.
4. Moving remote terminals onto Winter's pty layer; a remote terminal is just another
   `Connection` implementation in this design.

## State before the swap (Zed)

Data flow before the migration:

```mermaid
flowchart LR
    Shell[Shell process / remote] -->|bytes| Reader[PTY event loop]
    Reader -->|TerminalBackendEvent| Term["Terminal entity with FairMutex of alacritty Term"]
    Term -->|sync builds Content| View[TerminalView]
    View --> Element["TerminalElement with GPUI painting"]
    Keys[GPUI key events] -->|to_esc_str| Term
    Term -->|Notifier| Shell
    Mouse[GPUI mouse events] -->|selection / tracking| Term
```

Ownership:

| Concern | Where it lives today |
| --- | --- |
| VT parsing, buffer, modes, cursor | `alacritty_terminal::Term` behind `FairMutex` |
| PTY spawn, shell selection, env | `crates/terminal/src/terminal.rs` (`TerminalBuilder`, `new_term`) and `alacritty.rs` (`open_pty`) |
| Event loop and child lifetime | `Terminal` + `alacritty_terminal::event_loop` |
| Scrollback configuration | `TerminalBuilder` / `pty_term_config` (`DEFAULT_SCROLL_HISTORY_LINES`, `MAX_SCROLL_HISTORY_LINES`) |
| Selection (simple, word, line), vi mode | `terminal.rs` (`Selection`, `SelectionType`, `vi_motion`) |
| Search | `alacritty_terminal::term::search`, cached in `Terminal::matches` |
| Hyperlinks | `alacritty/hyperlinks.rs` plus path detection in `terminal_view/src/terminal_path_like_target.rs` |
| Projection to the view | `make_content` / `Content` / `IndexedCell` / `Cell` |
| Painting | `terminal_view/src/terminal_element.rs` (3,130 lines), GPUI text layout |
| Input encoding | `mappings/keys.rs` (`to_esc_str`) + `Terminal::input` |
| Panel, tabs, persistence | `terminal_panel.rs` (3,445 lines) and `persistence.rs` |

The stable seam is the `Terminal` entity's public surface used by `terminal_view`:
`last_content()`, `Content`, `IndexedCell`, `Cell`, `Cursor`, `Modes`, `Selection`,
`Range`, `scroll_*`, `try_keystroke`, `mouse_*`, `find_matches`, `selection_text`,
`working_directory`, and the `Event` enum. Keeping this surface (or an equivalent) is the
cheapest migration path; it lets the 3k-line element and the 3.4k-line panel stay put.

Features that must keep working (baseline for parity):

- local shells on Windows (ConPTY), macOS and Linux; WSL and custom profiles;
- remote/collab terminals and task terminals, including exit status;
- shell environment injection (`ZED_TERM`, `TERM_PROGRAM`, …) and init commands;
- scrollback + search + select-all + copy/paste (bracketed paste) + vi mode;
- OSC 8 links, URL/path detection and ctrl-click;
- OSC 0/2 titles, OSC 7 / OSC 9;9 working directory tracking and breadcrumbs;
- OSC 52 clipboard, OSC 133 prompt marks, OSC 777 notifications, bell;
- alternate screen, mouse tracking, focus reporting, application cursor keys;
- cursor shape/blink, background/foreground and 256/24-bit colours from the Zed theme;
- pane serialization/restoration and display-only terminals (`replace_display_output`);
- sixel/kitty images if they are to remain supported (today they are not painted by GPUI);
- accessibility of the terminal text.

## Winter's current embedding surface

Winter's dependency ring is `utils → types → {buffer, vt} → adapter → term`; `winter` is the
only crate that sees everything. `winter::embed::Surface` (ADR 082) composes a `Control`, a
`View` and a `renderer::Renderer`, fed by a host-owned `Connection`:

```mermaid
flowchart LR
    Host[Embedding host] -->|feed bytes| Conn["Connection: Session or Queue"]
    Conn --> Control["Control: term::Terminal plus View"]
    Control --> Renderer["renderer::Renderer: software or GPU"]
    Renderer -->|0xAARRGGBB pixels| Host
```

`Surface` already provides: `write`, `paste`, `key`, `mouse`, `scroll_by`, `resize`,
`render`, `pixels`, `frame_size`, `take_events`, `size`, `title`, `color_table`,
`press`/`drag`/`drag_scroll`, `selection_text`, `clear_selection`, `pump`, `close`.

What it does **not** expose is exactly what a GPUI host needs:

- a screen snapshot (`grid::Screen`) with rows, runs, attributes, cursor, marks;
- scroll position and maximum (`View::scroll`, `Control::max_scroll`);
- the selection itself (only its text);
- search matches, row/history text and link lookup;
- working directory, bracketed-paste state, input modes, cursor blinking;
- clipboard/OSC 52 content, notification/exit details;
- a renderer-free build (today `winter` always links `renderer` and `audio`);
- scrollback sizing (Winter uses `buffer::DEFAULT_SCROLLBACK_HEIGHT`).

`Control` has most of these methods, but it is hidden inside `Surface`, and `Surface`'s
constructor requires a measured font, atlas settings, a shaper and a rasteriser even when the
host supplies its own pixels.

All of the gaps above are now closed: `Engine` exposes the snapshot, scroll, selection, search,
links, modes, title, cwd, cursor and events; `render` is a feature; and `Control` (through
`Engine`) takes a scrollback height.

## Options considered

| Option | What it means | Why not / why |
| --- | --- | --- |
| A. Swap only `term::Terminal` | Use Winter's `term::Terminal` + `buffer` directly in `alacritty.rs`, keep Zed's `Control`-equivalent glue | Duplicates selection, scrolling, search, links and event policy that Winter already has in `Control`/`View`; two places to fix. |
| B. Adopt `embed::Surface` pixels | Paint Winter's `0xAARRGGBB` frame as an image in GPUI | Abandons Zed's font stack, ligatures, fallbacks, contrast correction and accessibility; adds a full-frame upload each paint; Winter's font discovery becomes a second font system. Good for wasm/headless, wrong for an editor. |
| **C. Adopt `Control` + `View` + `grid`, paint with GPUI** | New renderer-free `Engine` in Winter; `Content` adapter (or direct runs) feeds `TerminalElement` | **Recommended.** Keeps GPUI rendering and Zed's process layer; reuses Winter's emulation, selection, search and links; incremental and reversible. |
| D. Replace `terminal_view` with a Winter shell | Embed WinUI/AppKit/GTK pane in the editor | Contradicts the product (GPUI), duplicates the panel, tabs, keybindings and remote/task work. Not viable. |

Option C is the only one that satisfies all five goals.

## Recommended architecture

```mermaid
flowchart LR
    Shell[Shell / remote / task] -->|PtyCommand| Session["winter::session::Session: pty, child, reader"]
    Session -->|Connection| Engine["winter::embed::Engine: Control plus View plus grid"]
    Engine -->|"grid::Screen"| Adapter["Zed projection (winter_backend)"]
    Adapter --> View[TerminalView]
    View --> Element["TerminalElement with GPUI painting"]
    Keys["GPUI keys, mouse, IME"] --> Input["Zed input mapping"]
    Input -->|"winter::input::Event or encoded bytes"| Engine
    Engine -->|write / resize / close| Session
```

### Crate and module layout

Keep both crates and the public `Terminal` API. The emulator is behind one internal module:

```text
crates/terminal/src/
  terminal.rs          # Terminal entity, events, pty event loop, Content projection
  winter_backend.rs    # WinterBackend: owns winter::embed::Engine; Screen -> Content
  hyperlinks.rs        # host link matcher (URLs and configured path regexes)
```

`winter_backend::WinterBackend` is deliberately small and mirrors only what `Terminal` needs:
feed/pump, resize, snapshot-to-`Content`, scroll, selection, search, links, vi, input, events.
There is no `EmulatorBackend` trait: with one backend there is nothing to abstract over.

### Process ownership lives in Winter

The process layer has moved into Winter: `TerminalBuilder` builds a
`winter::session::PtyCommand` (program, arguments, working directory, environment) and calls
`Session::spawn_with`, which creates the pty, starts the reader and returns the `Connection` the
engine drains. Zed keeps what it needs from the process: `Session::process_id`,
`master_fd()` (Unix) and `process_handle()` (Windows) feed `PtyProcessInfo`, which drives
foreground-process reporting and title updates exactly as before.

Consequences:

- `TerminalBuilder` still chooses the shell, builds env, decides history size and resolves
  remote/WSL/task behaviour; it no longer owns the pty.
- `HeadlessTerminal` keeps its plain-subprocess path and feeds bytes to the same engine.
- `alacritty_terminal` is gone. Zed's `Cell` is its own type; the projection fills it from
  Winter's `TextAttribute` and the run's OSC 8 hyperlink.

#### Exit reporting

`Session` has no event channel of its own. The engine records `TerminalEvent::Exited { code }`
when `Connection::exit_status`/`exited` says the client is gone, and `Terminal` turns that into
`register_task_finished` (the same path a non-pty subprocess uses).

On Windows this needed one addition to Winter: ConPTY keeps the output pipe open after the
client exits, so a pump that only wakes on output would never report the exit. `Session::spawn_with`
now waits on a duplicated process handle on its own thread and calls the host's `wake` when it
is signalled; `Pty::duplicate_process_handle` and `server::pty::wait_for_exit` expose the handle.
Zed then learns about the exit on the next pump, without polling.

#### Signal mask

A pty forks from the calling thread, so a client spawned on a worker thread would inherit that
thread's blocked signals and lose Ctrl-C. `PtyCommand::signal_mask` carries the mask to use: Zed
captures the foreground thread's mask with `SignalMask::current()` and hands it to the command;
`Pty::spawn` installs it around the fork and restores the thread afterwards.

### Projection to `terminal_view`

Two stages, to keep the first PR small:

1. **Adapter stage (default for the migration).** Build Zed's existing `Content` from
   `grid::Screen`: expand runs into cells, map `TextAttribute`/`TextColor` to Zed's
   `Cell`/`Color`, map cursor shape/blink, `display_offset = view.scroll()`,
   `total_lines = screen.document_height`. `terminal_element.rs` is unchanged, so painting,
   contrast correction, ligatures and accessibility keep working while the emulator changes.
2. **Run stage (follow-up).** Teach `TerminalElement::layout_grid` to consume
   `grid::RowSnapshot` runs directly, removing the per-frame cell expansion and the adapter's
   allocation. This is an optimization, not a prerequisite.

Type mapping:

| Zed (today) | Winter |
| --- | --- |
| `Content` | `winter::grid::Screen` (+ `InputModes`) |
| `IndexedCell` / `Cell` | `RunSnapshot`/`OutputCell` cells |
| `Color`, `NamedColor`, `Rgb` | `types::TextColor`, `ColorAlias`, `ColorTable` |
| `Modes` | `types::InputModes` |
| `Cursor`, `CursorShape` | `Screen.cursor`, `cursor_shape`, `cursor_blinking` |
| `Selection`, `Range`, `SelectionType` | `winter::view::Selection` (`anchor`, `end`, `block`, `row_span`) |
| `alacritty` search `Match` | `buffer::TextMatch` |
| `Hyperlink` | `links::Link` / `RunSnapshot.hyperlink` |
| `display_offset` | `View::scroll()` |
| `scrolled_to_top` / `scrolled_to_bottom` | `scroll == max_scroll` / `scroll == 0` |
| `total_lines` / `viewport_lines` | `Screen.document_height` / `Screen.height` |
| `working_directory` | `Terminal::current_working_directory` (OSC 7) + OSC 9;9 |
| `Event::Bell` | `TerminalEvent::Bell` |
| `Event::BlinkChanged` | `TerminalEvent::CursorBlinkingChanged` |
| `TerminalBackendEvent::ChildExit` | `TerminalEvent::Exited { code }` |

### Input

Winter has the more complete encoder (Win32 input records, kitty keyboard protocol, AltGr,
modifier sides). It expects `winter::input::Event`, which carries `virtual_key`, `scan_code`
and `repeat_count`. GPUI's `Keystroke` does not expose all of those portably.

Migration order:

1. Keep Zed's `to_esc_str` for encoding and call `engine.write(bytes)`. This is a one-line
   change and preserves today's behaviour exactly.
2. Add a `GPUI → winter::input::Event` mapping for the zones where GPUI has the data (macOS/
   Linux key + modifiers + key_char; Windows virtual key/scan code when available) and switch
   to `engine.key(&event)` so Zed inherits Winter's WT parity.

`paste` uses `engine.paste(text)` (bracketed paste is decided by Winter). IME commits use
`Event::Text` or `engine.write(text)`; both paths already exist.

### Selection, search, links, marks

- Selection lives in Winter's `View` in document coordinates. Expose it and paint via
  `Selection::row_span`; Zed's private selection kinds (simple, semantic/word, lines) map to
  `select`, `select_word` and `select_line`, and Winter's `block` flag becomes available for
  Alt-drag if the product adopts it. Multi-click semantics are already implemented in
  `Surface::press`.
- Search: `engine.find(query)` → `TextMatch` (document coordinates) → Zed's `Range`.
  `scroll_to_row`/`scroll_to` replace Zed's `ScrollToPoint`.
- Links: `engine.link_at(document_cell)` covers OSC 8 and printed URLs. Zed's path-like
  detection stays for file paths, fed by `engine.row_text`/`engine.history_text` and the
  working directory.
- Marks: `Screen.marks` gives prompt ticks and error state for the scrollbar; OSC 133 is
  already parsed by Winter.

### Vi mode

Winter has no vi mode; it is an editor affordance, not an emulator requirement. Keep it in Zed
as an overlay:

- keep a vi cursor `(column, document_row)` in `Terminal`;
- translate motions to document cells using Winter's screen/row facts;
- when vi mode selects, call `View::select`/`extend` so copy uses Winter's copy path;
- paint the vi cursor in `TerminalElement` as today.

This is the largest piece of Zed logic that does not disappear, and it should be scheduled as
its own phase.

### Events and side effects

Map Winter events to Zed's `Event`:

| Winter | Zed |
| --- | --- |
| `Bell` | `Event::Bell` + bell flash (Zed's own animation) |
| `Notification { title, body }` | platform notification (existing behaviour) |
| `Exited { code }` | `Event::CloseTerminal` + task completion with status |
| `TitleChanged` | `Event::TitleChanged` |
| `WorkingDirectoryChanged` | `Event::BreadcrumbsChanged` / path hyperlink base |
| `CursorBlinkingChanged` | `Event::BlinkChanged` |
| `ClipboardStore(text)` | clipboard write (OSC 52) |
| `SelectionsChanged` | repaint |

`ColorTable` comes from `engine.color_table()`; Zed writes theme colours there, so programs'
OSC 10/11 still win on the next frame.

### Scrollback

Zed lets `TerminalSettings` choose `max_scroll_history_lines` (with constants in
`terminal.rs`). The engine is built with `Engine::new_with_scrollback` and that value, so the
history limit is the configured one rather than Winter's `DEFAULT_SCROLLBACK_HEIGHT`.

On Windows the in-process console host used to repaint a shifted screen instead of reporting a
scroll, so nothing ever entered the terminal's history. The host now emits `CSI n S` when its
screen scrolls, and a full-page `CSI S` in the buffer saves its top rows like a line feed does.

## Proposed changes to Winter's embedding API

> Implemented. The PR series in Appendix D landed these changes; the section is kept as the
> record of the contract Zed depends on. Subsequent additions made while porting process
> ownership: `PtyCommand` cwd/env/accessors, `Session::process_id`/`master_fd`/`process_handle`,
> and the exit watcher (`Pty::duplicate_process_handle`, `server::pty::wait_for_exit`).

The changes are additive. Default features keep the existing shells building; the three
features that shells rely on (`pty`, `notifications`, `settings`) are untouched.

### 1. A renderer-free `Engine`, and `Surface` as `Engine + renderer`

```toml
[features]
default = ["pty", "notifications", "settings", "render"]
render = ["dep:renderer"]
```

`render` gates the renderer and `terminal_render`; `audio` and `winter-icon` stay
unconditional because they are small and `Control::take_sounds` uses `audio` even in an
embedding.

```rust
// winter::embed
pub struct Engine {
    control: Control,
    view: View,
    size: (i32, i32),
}

impl Engine {
    pub fn new(connection: Box<dyn Connection>, columns: i32, rows: i32) -> Self;

    // bytes and surface state
    pub fn pump(&mut self) -> bool;
    pub fn resize(&mut self, columns: i32, rows: i32);
    pub fn size(&self) -> (i32, i32);

    // what a host paints
    pub fn snapshot(&mut self) -> grid::Screen;
    pub fn scroll(&self) -> i32;
    pub fn max_scroll(&mut self) -> i32;
    pub fn scroll_to(&mut self, scroll: i32);
    pub fn scroll_to_top(&mut self);
    pub fn scroll_to_bottom(&mut self);

    // input
    pub fn write(&mut self, text: &str);
    pub fn write_bytes(&mut self, bytes: &[u8]);
    pub fn paste(&mut self, text: &str);
    pub fn key(&mut self, event: &input::Event);
    pub fn focus(&mut self, focused: bool);
    pub fn mouse(&mut self, event: &MouseEvent) -> bool;
    pub fn is_tracking_mouse(&self) -> bool;
    pub fn bracketed_paste(&self) -> bool;
    pub fn input_modes(&self) -> types::InputModes;

    // selection
    pub fn press(&mut self, cell: (i32, i32), now: Instant) -> usize;
    pub fn drag(&mut self, cell: (i32, i32));
    pub fn drag_scroll(&mut self, outside: i32, now: Instant);
    pub fn selection(&self) -> Option<&view::Selection>;
    pub fn set_selection(&mut self, selection: Option<view::Selection>);
    pub fn selection_text(&mut self) -> Option<String>;
    pub fn clear_selection(&mut self);
    pub fn select_all(&mut self);
    pub fn select_word_at(&mut self, cell: (i32, i32));
    pub fn select_row_at(&mut self, cell: (i32, i32));
    pub fn set_alternate_scroll(&mut self, enabled: bool);
    pub fn set_default_cursor_style(&mut self, shape: types::CursorType);

    // queries
    pub fn find(&mut self, query: &str) -> Vec<buffer::TextMatch>;
    pub fn search_handle(&self) -> SearchHandle;
    pub fn link_at(&mut self, cell: (i32, i32)) -> Option<links::Link>;
    pub fn row_text(&mut self, document_row: i32) -> String;
    pub fn history_text(&mut self, end: i32, lines: usize) -> String;
    pub fn clear_saved_screen(&mut self);
    pub fn shrink_to_used(&mut self);

    // host facts
    pub fn title(&self) -> Option<&str>;
    pub fn working_directory(&self) -> Option<&str>;
    pub fn cursor_visible(&self) -> bool;
    pub fn color_table(&mut self) -> Arc<Mutex<ColorTable>>;
    pub fn take_events(&mut self, now: Instant) -> Vec<TerminalEvent>;
    pub fn close(&mut self);

    #[cfg(feature = "rehydrate")]
    pub fn rehydration(&mut self) -> Vec<u8>;
}

#[cfg(feature = "render")]
pub struct Surface { engine: Engine, renderer: ... }
```

`Surface` keeps its current API as delegating wrappers; `render`/`pixels`/`frame_size`
remain the only renderer-dependent methods. This lets a shell keep using `Surface` unchanged
and lets an editor use `Engine` with no font, atlas, shaper or rasteriser.

Why an `Engine` rather than exposing `Control` + `View` and letting the host compose them:
the composition is exactly the order-sensitive "pump, refresh, palette, invalidate, paint"
set that ADR 082 created `Surface` to prevent hosts from re-deriving. `Engine` is that
composition minus the renderer.

### 2. Selection and screen facts

`view::Selection` is already public with public fields and `row_span`. Add accessors on
`Engine` (above) and, if desired, `Selection::bounds()` publicly so a painter does not have to
sort anchor/end itself. `grid::Screen` already has rows/runs/cursor/marks; add:

```rust
pub struct Screen {
    // existing fields ...
    pub alternate: bool,
    pub input_modes: types::InputModes,
    pub cursor_shape_explicit: bool,         // whether DECSCUSR set it
    pub selection: Option<SelectionSpans>,   // resolved per visible row, for painting
    pub images: Vec<ImageBand>,              // sixel/kitty bands intersecting the viewport
}
```

The last two close the only real painting gaps (selection highlight and images).

### 3. Events

```rust
pub enum TerminalEvent {
    Bell,
    Notification { title: String, body: String },
    Exited { code: Option<i32> },
    TitleChanged(String),
    WorkingDirectoryChanged(Option<String>),
    CursorBlinkingChanged(bool),
    ClipboardStore(String),
    SelectionsChanged,
}
```

`Control::pump` should drain `Terminal::take_clipboard_content`, `current_working_directory`
and `take_conemu_working_directory`, and report changes once. Today it only observes the
title. Shells ignore variants they do not care about.

### 4. Scrollback configuration

```rust
impl Control {
    pub fn new_with_scrollback(
        connection: Box<dyn Connection>,
        size: (i32, i32),
        max_scrollback: usize,
    ) -> Self;
}
```

`PageManager` needs the limit when it creates main pages; `TextBuffer::with_dimensions`
already takes it. Keep the current constructor as the default.

### 5. Focus reporting

`term::Terminal::handle_focus` exists but `Control` never calls it. Add
`Engine::focus(bool)` / `Control::focus(bool)` so programs that request focus events
(DECSET 1004) behave correctly in the editor.

### 6. Publishing and versioning

Winter is `publish = false` today, so Zed has two choices:

- pin a git revision (`winter = { git = "...", rev = "..." }`), resolve the path crates from
  the same repository, and update deliberately; or
- upstream publishes `winter` and its public dependency crates (`term`, `buffer`, `types`,
  `vt`, `adapter`, `utils`), with a semver policy and an MSRV.

Recommendation: start with a pinned git revision (fastest, no upstream release work), and ask
upstream for a `winter` facade re-exporting the few foreign types Zed needs (`TextMatch`,
`InputModes`, `TextAttribute`, `TextColor`, `ColorAlias`, `ColorTable`, `CursorType`, `Link`,
`Selection`) so Zed does not take direct dependencies on Winter's internal crates. This also
avoids the `buffer` package-name collision with Zed's existing `buffer` crate; if direct access
is unavoidable, alias it (`winter_buffer = { package = "buffer", ... }`).

### 7. `Connection` exit status

`Connection::exited()` is a bool. Zed's task terminals need the status to complete a task.
Add either:

```rust
fn exit_status(&mut self) -> Option<i32> { None }
```

or carry it in `TerminalEvent::Exited { code }`. The latter is preferred because it does not
change every implementor.

## Migration plan

Each phase is a mergeable PR with a clear exit criterion. This is the plan as executed; the
runtime flag and the old backend described below have since been removed.

### Phase 0 — Spike and upstream API (1–2 weeks)

- Add `winter` as a pinned git dependency with `default-features = false`.
- Implement `Engine` upstream (or in a branch) with item 1 of the API proposal.
- Write a prototype that feeds a fixed byte stream, takes `snapshot()` and prints text/attrs.
- Build the differential harness skeleton (phase 1).
- Exit: `cargo test -p winter` and `cargo check -p terminal` with the new dependency;
  a snapshot from a recorded Zed session matches the current screen text.

### Phase 1 — Backend seam and shadow mode

- Introduce `EmulatorBackend`; implement `AlacrittyBackend` (wrapper over today's code) and
  `WinterBackend`.
- Add `ZedConnection` and route PTY bytes through it for Winter.
- Add a hidden setting/environment flag (`ZED_TERMINAL_BACKEND=winter|alacritty|both`) and a
  test-only shadow mode that feeds both backends and compares snapshots after every sync.
- Exit: all existing `crates/terminal` tests pass on both backends; shadow mode reports zero
  divergence on the recorded corpus and on the existing test suite.

### Phase 2 — Default rendering from Winter

- Build `Content` from `grid::Screen` in the adapter stage.
- Map colours through `ColorTable`, cursor, modes and scroll.
- Keep `terminal_element.rs` unchanged.
- Exit: visual and interaction parity on Windows/macOS/Linux for the feature checklist;
  `terminal_view` tests pass unchanged.

### Phase 3 — Selection, search, links, marks, vi

- Replace `alacritty` selection/search/link calls with `Engine` calls.
- Port vi mode as a Zed overlay.
- Wire prompt marks to the scrollbar if the product keeps them.
- Exit: copy/paste, select-all, word/line selection, search navigation, ctrl-click
  links and vi mode behave as today.

### Phase 4 — Input parity

- Map GPUI events to `winter::input::Event` where the platform data permits.
- Switch `try_keystroke` from `to_esc_str` to `Engine::key`; keep the old encoder behind the
  flag for comparison.
- Exit: differential input tests over a key matrix (modifiers, AltGr, kitty modes, Win32
  records, IME, option-as-meta) produce identical bytes.

### Phase 5 — Flip default, delete the old emulation

- Make Winter the default; keep the flag for one release cycle.
- Remove `alacritty_terminal::Term` usage; keep only `tty` (or replace it separately).
- Remove `vte`/`alacritty` search/hyperlink code and the `mappings::colors` path that only
  served alacritty.
- Update `crates/terminal/Cargo.toml`, `AGENTS.md`/docs and release notes.
- Exit: the old backend is deleted, the fork's emulation code is unused, and the differential
  harness runs in CI against the last old-backend tag.

### Rollback

- Runtime flag selects the backend; the old backend is compiled until phase 5.
- Winter is pinned by revision; a bad upstream change is a one-line revert.
- `terminal_view` never depends on Winter types during the adapter stage, so a rollback does
  not touch the UI crate.

## Testing and validation

1. **Differential harness.** Feed identical byte streams to both backends; compare a normalized
   `Screen` (text per row, attribute runs, cursor, modes, scroll, title, cwd, responses,
   marks). Sources: Winter's conformance corpus, Zed's existing terminal tests, real sessions
   captured from `script`, and a fuzzer over random CSI/OSC/DCS sequences.
2. **Golden `Content` tests.** Snapshot the adapter's `Content` for a fixed corpus; review the
   diff by hand when Winter upgrades.
3. **Input differential.** Encode the same key/mouse matrix through both encoders; assert
   equal bytes or an explained, intended difference (e.g. kitty support improves).
4. **Feature checklist tests.** One integration test per row of the user-visible feature list:
   alt screen, mouse/focus, bracketed paste, OSC 52, OSC 7, OSC 133, title, bell,
   notifications, links, search, selection, scrollback, images (if supported).
5. **Platform matrix.** Windows ConPTY, macOS, Linux; local, WSL, remote SSH/collab, task and
   headless eval.
6. **Performance budgets.** Input-to-echo latency, frame time and memory for 10k/100k lines of
   output on the reference machines; `Engine::snapshot` allocation is the main new cost.
7. **Accessibility.** Build the accesskit tree from `Screen` runs and test with the existing
   accessibility harness.
8. **CI.** Add a `terminal-winter` job that runs the differential suite and a `winter`-pinned
   upgrade job that runs the conformance corpus.

## Risks and mitigations

| Risk | Impact | Mitigation |
| --- | --- | --- |
| Winter is early and its embedding API will change | Build breaks, rework | Pin a revision; keep `Engine` behind Zed's `EmulatorBackend`; contribute the API upstream; fork only if needed |
| Missing vi mode | Feature regression | Keep vi as a Zed overlay; phase 3 deliverable |
| Missing scrollback configuration | User-visible limit change | Upstream `Control::new_with_scrollback`; block phase 2 on it or document the temporary default |
| Images (sixel/kitty) not paint-able via `Screen` | Feature regression | Add image bands to `Screen`/`Engine`, or keep the current limitation (GPUI does not paint them today) |
| Path-like link detection differs | Ctrl-click regression | Keep Zed's `terminal_path_like_target` on top of `row_text`/cwd |
| OSC 52 / notifications / cwd not surfaced | Feature regression | Event additions (API 3) are prerequisites for phase 3 |
| Snapshot allocation per frame | Frame time, GC-like pauses | Adapter stage measures; run stage consumes runs directly; cache unchanged rows |
| GPUI lacks virtual key/scan code portably | Win32 input parity | Keep Zed's encoder first; migrate per platform where data exists |
| Winter's pty/conhost is not used | Two process layers long-term | Accept for now; the `Connection` seam makes a later swap local to `connection.rs` |
| Winter `publish = false` / supply chain | Dependency management | Pin git rev + `Cargo.lock`; request releases; vendoring is a last resort |
| Licence | Legal | Winter is MIT OR Apache-2.0; compatible with Zed's GPL-3.0-or-later; add to third-party notices |
| MSRV/edition | Build | Winter requires Rust 1.98/edition 2024; Zed pins 1.100, so compatible |
| Two projects to maintain | Long-term cost | Commit to upstreaming `Engine` + tests; keep the adapter thin and documented |

## Open questions

1. Does upstream want `Engine` in `winter::embed`, or a separate `winter-core` facade crate?
2. Is Windows Terminal parity the right target for Zed users, or do we need an alacritty
   compatibility mode for a transition period?
3. Who owns vi mode long-term: Zed, or a Winter `view` extension?
4. Do we keep sixel/kitty painting in scope, and if so, does GPUI paint image bands or does the
   host upload textures?
5. What is the scrollback memory policy (per pane, global, setting default)?
6. Should Zed adopt Winter's `Session`/ConPTY after phase 5, or keep its fork's `tty`
   indefinitely?
7. Do we publish `winter` and its public crates, or keep the pinned git dependency?

## Appendix A — user-visible feature checklist

Used as the parity gate for phases 2–4.

- [ ] Local shell, custom command, WSL, task, remote and headless terminals
- [ ] Shell exit closes the pane; task exit records status
- [ ] Scrollback, page up/down, top/bottom, scrollbar drag
- [ ] Search: literal, regex if supported, case sensitivity, match navigation
- [ ] Selection: simple, word, line, select-all, copy, clear (block selection becomes
      available from Winter's `Selection::block`)
- [ ] Vi mode: motions, visual/line selection, yank, escape
- [ ] Paste, bracketed paste, multi-line paste warning (view layer)
- [ ] OSC 8 links, URL detection, path detection + ctrl-click
- [ ] OSC 0/2 title, OSC 7 / OSC 9;9 working directory, breadcrumbs
- [ ] OSC 52 clipboard, OSC 777 notifications, bell
- [ ] OSC 133 prompt marks / error ticks (if kept)
- [ ] Alternate screen, mouse tracking, focus reporting, bracket mode
- [ ] Cursor shape/blink, 256/24-bit colour, inverse, dim, underline styles
- [ ] Wide characters, emoji, combining marks, zero-width joiners
- [ ] Resize/reflow, DPI changes, cell metric changes
- [ ] Accessibility tree
- [ ] Pane serialization/restore and display-only output replacement
- [ ] Sixel/kitty images (scope decision)

## Appendix B — `crates/terminal/Cargo.toml` additions

```toml
[dependencies]
# Pinned while Winter is unpublished; path crates resolve inside the same repo.
winter = { workspace = true, features = ["pty"] }
```

The workspace pin keeps `default-features = false` and the terminal crate enables `pty`, which
is what provides `Session`. `alacritty_terminal` and `polling` have been removed.

## Appendix C — references

- Winter README and `docs/plan.md`
- Winter ADR 001 (workspace layering), 018 (egui first shell / crate boundaries),
  036 (`Control`/`Connection`/events), 080 (shells are crates), 082 (embedding surface),
  083 (frame server)
- Zed `crates/terminal/src/terminal.rs`, `winter_backend.rs`, `hyperlinks.rs`, `mappings/keys.rs`
- Zed `crates/terminal_view/src/terminal_element.rs`, `terminal_view.rs`, `terminal_panel.rs`
- Zed `crates/terminal/DESIGN-winter.md` (this document)

## Appendix D — Phase 0: upstream PR plan for Winter

### D.1 Ground rules

Winter's `CONTRIBUTING.md` is the contract for this work:

- one focused change per commit, with code, tests and the documentation that describes them in
  the same commit;
- a test that fails without the change, watched failing before the fix;
- `just gate` (fmt, clippy, deny, test, doc) run to completion, on the platforms the change
  touches;
- an ADR under `docs/adr/` when the change constrains future code, and a `docs/plan.md` row (and
  the README status table) kept true.

`Engine` is the working name. The ADR settles the final name; if reviewers prefer
`SurfaceCore` or `Embedded`, only the re-export names change. The shape below does not.

The compatibility gate is the three existing shells. `Surface` keeps its current API and
`pty`, `notifications` and `settings` keep their behaviour. Every PR must leave
`cargo check -p winter --all-features` and the shell crates green.

### D.2 PR series

Each PR is one commit, mergeable on its own, in this order. PRs 2–7 do not depend on each
other after PR 1, but landing them in order keeps the review surface small.

| PR | Subject | Main files | Exit criterion |
| --- | --- | --- | --- |
| 1 | `refactor(winter): split the embedding surface into an engine and a renderer` | `embed.rs`, `embed/engine.rs`, `embed/surface.rs`, ADR 105, `docs/adr/README.md`, `docs/plan.md` | `Surface` tests unchanged; new `Engine` tests pass; shells check |
| 2 | `feat(winter): expose engine state for a host that paints its own grid` | `embed/engine.rs`, `term_control.rs`, `grid.rs` | snapshot, scroll, selection, search, links and row/history text tested with `Queue` |
| 3 | `feat(winter): report title, cwd, clipboard and exit as events` | `term_events.rs`, `term_control.rs`, `embed/engine.rs` | each event reported once, from a queue-fed terminal |
| 4 | `feat(adapter): let a control choose its scrollback height` | `adapter/page_manager.rs`, `adapter/adapt_dispatch.rs`, `term_control.rs` | a 40-row history holds 40 rows and no more |
| 5 | `feat(winter): forward focus reporting from the engine` | `term_control.rs`, `embed/engine.rs` | DECSET 1004 replies `CSI I` / `CSI O` exactly once per change |
| 6 | `feat(winter): gate the renderer behind a feature` | `Cargo.toml`, `lib.rs`, `embed.rs`, `terminal_render.rs` | `--no-default-features` and the wasm target check; shells still build |
| 7 | `feat(winter): add the operations an editor's chrome needs` | `term_control.rs`, `embed/engine.rs` | clear-saved, shrink, alternate-scroll and default cursor tested |
| 8 (optional) | `feat(winter): re-export the types an embedding names` | `embed.rs`, `lib.rs`, doc tests | an embedding can name `TextMatch`, `InputModes`, `ColorTable`, `Link` without a second `buffer` dependency |

### D.3 PR 1: the Engine split

**Goal:** no behaviour change. `Surface` is refactored into `Engine` (state and input) plus the
renderer fields, and `Surface` delegates. The split is what lets a host with its own painter
use the same composition without a font, atlas, shaper or rasteriser.

**Files:**

- `crates/winter/src/embed.rs` — module root; declares `mod engine; mod surface;` and
  re-exports `Engine`, `Surface`, `Setup`.
- `crates/winter/src/embed/engine.rs` — `Control` + `View` + `size`; `new`, `pump`, `resize`,
  `size`, plus `pub(crate)` access to the control and view for `surface.rs`.
- `crates/winter/src/embed/surface.rs` — the existing surface, now holding `engine: Engine`
  and the renderer/shared/shaper state; every public method either delegates or composes with
  the renderer.
- `docs/adr/105-renderer-free-engine.md` — the decision record (outline in D.10).
- `docs/adr/README.md`, `docs/plan.md`, `README.md` — index and status rows.

**Shape:**

```rust
// embed.rs
mod engine;
mod surface;

pub use engine::Engine;
pub use surface::{Setup, Surface};
```

```rust
// embed/engine.rs
pub struct Engine {
    pub(crate) control: Control,
    pub(crate) view: View,
    size: (i32, i32),
}

impl Engine {
    pub fn new(connection: Box<dyn Connection>, columns: i32, rows: i32) -> Self {
        Self {
            control: Control::new(connection, (columns, rows)),
            view: View::new(),
            size: (columns, rows),
        }
    }

    pub fn pump(&mut self) -> bool {
        self.control.pump()
    }

    pub fn resize(&mut self, columns: i32, rows: i32) {
        self.control.resize(columns, rows);
        self.size = (columns, rows);
    }

    pub fn size(&self) -> (i32, i32) {
        self.size
    }
}
```

`Surface::render` needs both its renderer and the engine's control/view. `Surface` owns both
fields, so the borrow split is direct:

```rust
self.renderer
    .data_mut()
    .refresh(&mut self.engine.control, &self.engine.view, cursor_on, None);
```

**Tests:** the existing `Surface` tests move to `surface.rs` unchanged, which is the proof the
refactor is behaviour-preserving. New tests in `engine.rs`, all with `Queue` and no font:

- `a_fed_frame_reaches_the_snapshot` — feed `b"hi"`, `pump`, assert the first row's text.
- `a_resize_changes_the_snapshot_size` — `resize(8, 3)`, assert `snapshot().width/height`.
- `a_pump_with_no_bytes_reports_nothing` — `pump` is false after the queue drains.

**Gate:** `just fmt`, `just clippy`, `just test-crate winter`, `just gate`. The CI matrix
checks the three shells; locally run `cargo check -p winter --all-features`.

### D.4 PR 2: state accessors

**Goal:** make the engine's state readable by a host that paints cells itself. This is the
largest API PR, and it is deliberately read-only except for scrolling and selection.

Add to `Engine`: `snapshot`, `scroll`, `max_scroll`, `scroll_to`, `scroll_to_top`,
`scroll_to_bottom`, `cursor_visible`, `selection`, `set_selection`, `select_all`,
`select_word_at`, `select_row_at`, `find`, `search_handle`, `link_at`, `row_text`,
`history_text`, `input_modes`, `bracketed_paste`. PR 7 adds the editor-specific *operations*
(alternate scroll, default cursor style, clear-saved, shrink); they are listed in the API
sketch but are not part of this read-only PR.

Implementation notes:

- `snapshot` is `Control::snapshot(&self.view)`; the document-to-screen row conversion is
  `input::screen_to_document`, already in `winter::input`.
- `set_selection` needs a `View::set_selection(Option<Selection>)` (today `View` has `select`,
  `extend` and `clear_selection`; a direct setter is what search/select-all/vi need).
- `select_all` uses `Control::screen_width` and the snapshot's `document_height`, then
  `View::select`/`extend`.
- `find` wraps `Control::find_matches`, which returns `(Vec<TextMatch>, document_height)`.
- `search_handle` is the one addition that keeps Zed's search off the UI thread: clone the
  active page's `Arc<RwLock<TextBuffer>>` into a `SearchHandle` that is `Send + Sync` and
  exposes `find(&self, query)`. `Control::find_matches` stays for synchronous callers.
- `link_at` takes a document cell; `Engine` converts a screen cell with the view's scroll.

**Tests** (each with `Queue`):

- `a_snapshot_carries_the_rows_the_queue_fed`
- `a_scroll_moves_the_snapshot_and_clamps_at_both_ends`
- `the_selection_is_kept_in_document_coordinates_across_a_scroll`
- `a_search_returns_document_matches`
- `a_url_printed_as_text_is_a_link_at_its_cells`
- `history_text_stops_where_the_visible_screen_starts`
- `a_word_and_a_row_can_be_selected_from_a_cell`

**Gate:** `just gate`; `just doc` covers the new public docs.

### D.5 PR 3: events

**Goal:** the engine reports what happened as data, so the host owns the side effects.

Extend `TerminalEvent` with `TitleChanged(String)`, `WorkingDirectoryChanged(Option<String>)`,
`CursorBlinkingChanged(bool)`, `ClipboardStore(String)`, `SelectionsChanged`, and
`Exited { code: Option<i32> }`. `Control::pump` observes the title, cwd and clipboard queues and
records changes; `take_events` reports them once, along with the bell, notifications and exit.
The queues are `window_title`, `current_working_directory` (OSC 7),
`take_conemu_working_directory` (OSC 9;9), `take_clipboard_content` (OSC 52),
`take_bell_requests` and `take_notifications`.

**Tests:**

- `a_title_is_reported_once_when_it_changes`
- `osc7_reports_the_working_directory`
- `osc52_stores_clipboard_content_once`
- `an_exit_reports_its_code_once`
- `a_bell_is_one_event_per_flash` (already exists; keep it)
- `a_second_pump_reports_no_events`

Audit OSC 52 *queries* before this PR: `Terminal::take_clipboard_content` is the set path. If
Winter has no load/query reply, add a separate `TerminalEvent::ClipboardLoad { format }` and a
`Control::reply_clipboard` in a follow-up; do not pretend the event set is complete.

### D.6 PR 4: scrollback height

Thread a limit into `PageManager` instead of `DEFAULT_SCROLLBACK_HEIGHT` inside `get`:

```rust
impl PageManager {
    pub fn new_with_scrollback(scrollback_height: i32) -> Self;
    pub fn set_scrollback_height(&mut self, scrollback_height: i32);
}

impl Control {
    pub fn new_with_scrollback(
        connection: Box<dyn Connection>,
        size: (i32, i32),
        scrollback_height: i32,
    ) -> Self;
}
```

`AdaptDispatch` exposes the page manager setter, and `Control::new` keeps today's default.
Test: feed 100 lines into a 5×2 control with a 40-row history; assert `max_scroll` is at most
40 and the document height is `40 + 2`; feed 10 lines and assert nothing is evicted. Also test
that `reset` keeps the configured limit (or document that it restores the default).

### D.7 PR 5: focus

`term::Terminal::handle_focus` exists; `Control` never calls it. Add `Control::focus(bool)`,
`Engine::focus(bool)`, and `Surface::focus(bool)` (delegating). Test: feed `\x1b[?1004h`, call
`focus(true)`, assert the queue received `\x1b[I`; call `focus(true)` again, assert nothing;
call `focus(false)`, assert `\x1b[O`. Mirror `term`'s existing unit test at the control layer.

### D.8 PR 6: the render feature

```toml
[features]
default = ["pty", "notifications", "settings", "render"]
render = ["dep:renderer"]
```

Gate `embed::surface`, `terminal_render` and any module that names `renderer` types behind
`render`; keep `embed::engine`, `grid`, `view`, `input`, `term_connection`, `term_events` and
`find` unconditional. Leave `audio` and `winter-icon` unconditional: they are dependency-free
or tiny, and `Control::take_sounds` uses `audio` even in an embedding.

Checks:

- `cargo check -p winter --no-default-features`
- `cargo check -p winter --no-default-features --target wasm32-unknown-unknown`
- `cargo check -p winter --all-features`
- `just gate`

The wasm check is the one that proves the split; the default build still links `notify-rust`
and `settings`, which is why it is expected to fail on wasm.

### D.9 PR 7: the operations an editor's chrome needs

These exist in the alacritty-backed Zed adapter and have no Winter counterpart yet:

- `Control::set_alternate_scroll(bool)` — unset or set DECSET 1007 at creation, matching
  `AlternateScroll::Off` in Zed's settings.
- `Control::set_default_cursor_style(types::CursorType)` and `Screen.cursor_shape_explicit` —
  a default shape until DECSCUSR sets one, so a host can paint its own default without
  overriding the program. The screen flag says which one is in force.
- `Control::clear_saved_screen()` — the `ED 3`-plus-cursor-reset behaviour of Zed's `clear`
  action. `TextBuffer::clear_scrollback` already exists; the missing part is moving the cursor
  and the current line to the top row, as `clear_saved_screen` does today.
- `Control::shrink_to_used()` — drop the blank history rows a finished program
  leaves behind. The screen is the host's grid and keeps its own blank rows, so
  only the storage the buffer owns shrinks. This is Winter's counterpart of
  `Grid::truncate`, which Zed calls once a command's terminal has exited.

Tests: `alternate_scroll_is_a_host_setting`, `alternate_scroll_off_leaves_the_wheel_to_the_host`,
`a_default_cursor_style_is_reported_until_the_program_sets_one`,
`a_cleared_screen_keeps_the_current_line_at_the_top`, `shrinking_drops_only_the_unused_rows`,
and a default shape that reaches `Engine::snapshot`.

### D.10 ADR 105 outline

1. **Context.** ADR 082 made `Surface` the composition, but it always builds a renderer and
   needs a measured font. A host that paints cells with its own toolkit needs the composition
   without the renderer, and the current `Surface` hides the state it needs.
2. **Decision.** `Engine` is `Control + View` and is always available; `Surface` is
   `Engine + Renderer` behind `render`. The state accessors and events are the embedding
   contract; the renderer stays a shell concern.
3. **Consequences.** Shells are unchanged; the wasm build becomes possible; the composition
   order stays in one place; `Surface` gains a field rather than losing an API.
4. **Alternatives.** Expose `Control` and `View` directly (rejected: hosts re-derive the
   order-sensitive composition); add a separate `embed-core` crate (rejected: a second home
   for `Control`); return pixels from `render` (rejected: the borrow, ADR 082).

### D.11 Verification and rollout

- `just gate` on the three CI platforms; `just test-long` only if an `#[ignore]`d case is
  touched.
- `cargo check -p winter --no-default-features --target wasm32-unknown-unknown` in the PR
  description, with the observed result.
- A shell smoke test is manual and not a gate: `cargo run -p app` on each platform.
- Update `docs/plan.md` and the README status row when the embedding split lands, because the
  `crates/winter` row currently describes only `Surface`.
- If a trap is discovered (for example, "an embedding that paints cells uses `Engine`, not
  `Surface`"), put it under **Suggested `CONTRIBUTING.md` additions** in the PR description;
  do not add a rule mid-feature.

## Appendix E — `ZedConnection` implementation sketch

> Historical. This appendix records the first seam — Zed implementing
> `winter::term_connection::Connection` over its own pty. Process ownership moved to Winter's
> `Session` (see "Process ownership lives in Winter"), so `ZedConnection`, `CellMetrics` and the
> reader loop below are gone. E.8 and E.9 are kept current.

The goal is to keep Zed's process layer and satisfy Winter's `Connection` trait. This appendix
is grounded in the code as it stood before the swap: `open_pty` returned
`alacritty_terminal::tty::Pty` (`crates/terminal/src/alacritty.rs`), `spawn_event_loop` built an
alacritty `EventLoop` around a `Term`, and `TerminalType::Pty` stored a `PtySender` plus
`PtyProcessInfo` (`crates/terminal/src/terminal.rs`).

### E.1 What changes, what stays

Stays: `pty_options`, `open_pty`, shell/env construction, `PtyProcessInfo`, activation scripts,
init commands, `write_to_pty` semantics, remote/SSH, WSL, task completion and display-only
terminals.

Changes: the alacritty `EventLoop` no longer parses into a `Term`; a reader loop forwards raw
bytes into a channel, and the UI thread pumps them into `winter::embed::Engine`.

### E.2 Data structures

```rust
use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite};
use async_channel::{Receiver, Sender, TryRecvError};
use futures::channel::mpsc::UnboundedSender;
use polling::{Event as PollEvent, Events, PollMode, Poller};

pub(crate) struct ZedConnection {
    output: Receiver<Vec<u8>>,
    commands: CommandSender,
    exit: Arc<ExitState>,
    metrics: Arc<CellMetrics>,
}

#[derive(Clone)]
pub(crate) struct CommandSender {
    tx: Sender<PtyCommand>,
    poller: Arc<Poller>,
}

impl CommandSender {
    fn send(&self, command: PtyCommand) -> io::Result<()> {
        self.tx
            .try_send(command)
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        self.poller.notify()
    }
}

pub(crate) enum PtyCommand {
    Input(Vec<u8>),
    Resize {
        columns: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    },
    Shutdown,
}

#[derive(Default)]
pub(crate) struct ExitState {
    ended: AtomicBool,
}

#[derive(Default)]
pub(crate) struct CellMetrics {
    width: AtomicU16,
    height: AtomicU16,
}

impl CellMetrics {
    pub(crate) fn set(&self, width: u16, height: u16) {
        self.width.store(width, Ordering::Release);
        self.height.store(height, Ordering::Release);
    }

    pub(crate) fn get(&self) -> (u16, u16) {
        (self.width.load(Ordering::Acquire), self.height.load(Ordering::Acquire))
    }
}

pub(crate) enum OutputFeed {
    Channel(Sender<Vec<u8>>),
    Queue(winter::term_connection::Queue),
}

impl OutputFeed {
    pub(crate) fn feed(&self, bytes: &[u8]) {
        match self {
            Self::Channel(tx) => {
                tx.try_send(bytes.to_vec()).ok();
            }
            Self::Queue(queue) => queue.feed(bytes),
        }
    }
}
```

`CommandSender::send` pushes the command and calls `poller.notify()` so the reader wakes.
`Output` is an unbounded `async_channel`; the UI thread drains it with `try_recv`, the reader
sends with `try_send`.

### E.3 The reader loop

The loop is the alacritty `EventLoop` (`alacritty_terminal/src/event_loop.rs` in the fork)
with the `Term`/`State` parser removed. The fork is already a dependency, so adapting it inside
Zed is a local change; keep the `SAFETY:` note on the one `register` call.

```rust
fn spawn_reader(
    mut pty: tty::Pty,
    poll: Arc<Poller>,
    output: Sender<Vec<u8>>,
    commands: Receiver<PtyCommand>,
    exit: Arc<ExitState>,
    events: UnboundedSender<PtyEvent>,
    drain_on_exit: bool,
) -> io::Result<std::thread::JoinHandle<()>> {
    // SAFETY: the pty lives in this thread for as long as the poller does, and
    // it is deregistered before the thread ends.
    unsafe { pty.register(&poll, PollEvent::readable(0), PollMode::Level)?; }

    std::thread::Builder::new()
        .name("zed terminal reader".into())
        .spawn(move || {
            let mut events_buf = Events::with_capacity(
                std::num::NonZeroUsize::new(64).expect("a constant event capacity"),
            );
            let mut buf = vec![0u8; 64 * 1024];
            let mut queue: VecDeque<Vec<u8>> = VecDeque::new();
            let mut wants_write = false;

            loop {
                events_buf.clear();
                if let Err(error) = poll.wait(&mut events_buf, None) {
                    if error.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }

                loop {
                    match commands.try_recv() {
                        Ok(PtyCommand::Input(bytes)) => queue.push_back(bytes),
                        Ok(PtyCommand::Resize {
                            columns,
                            rows,
                            cell_width,
                            cell_height,
                        }) => pty.on_resize(WindowSize {
                            num_lines: rows,
                            num_cols: columns,
                            cell_width,
                            cell_height,
                        }),
                        Ok(PtyCommand::Shutdown) => return,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return,
                    }
                }

                // Child first: a final read may still be possible (drain_on_exit).
                if let Some(ChildEvent::Exited(status)) = pty.next_child_event() {
                    if drain_on_exit {
                        read_until_eof(&mut pty, &mut buf, &output);
                    }
                    exit.ended.store(true, Ordering::Release);
                    let event = match status {
                        Some(status) => TerminalBackendEvent::ChildExit(status),
                        None => TerminalBackendEvent::Exit,
                    };
                    events.unbounded_send(PtyEvent::Event(event, 0)).ok();
                    return;
                }

                loop {
                    match pty.reader().read(&mut buf) {
                        Ok(0) => break,
                        Ok(count) => {
                            output.try_send(buf[..count].to_vec()).ok();
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        #[cfg(target_os = "linux")]
                        Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                        Err(_) => return,
                    }
                }
                events
                    .unbounded_send(PtyEvent::Event(TerminalBackendEvent::Wakeup, 0))
                    .ok();

                if !queue.is_empty() {
                    match write_queue(&mut pty, &mut queue) {
                        Ok(wants) if wants != wants_write => {
                            wants_write = wants;
                            let interest = if wants_write {
                                PollEvent::all(0)
                            } else {
                                PollEvent::readable(0)
                            };
                            pty.reregister(&poll, interest, PollMode::Level).ok();
                        }
                        _ => {}
                    }
                }
            }
        })
}
```

The sketch omits the `write_queue`/`read_until_eof` bodies; they are direct ports of the
fork's `pty_write` and `pty_read` without the parser. `EventedReadWrite`/`EventedPty`/
`OnResize` are imported for the reader, child and resize calls. The important properties:

- every readable event drains the pty until `WouldBlock`;
- a child exit drains remaining output before `ended` is set, matching `drain_on_exit`;
- commands are handled before reads so user input is not starved;
- `Poller::notify()` makes a command wake a blocked `wait`.

### E.4 The Connection impl

`ZedConnection::spawn` creates the output and command channels and the poller, starts the reader,
and returns the injection sender the host keeps:

```rust
impl ZedConnection {
    pub(crate) fn spawn(
        pty: tty::Pty,
        metrics: Arc<CellMetrics>,
        events: UnboundedSender<PtyEvent>,
        drain_on_exit: bool,
    ) -> io::Result<(Self, Sender<Vec<u8>>, std::thread::JoinHandle<()>)> {
        let (output_tx, output) = async_channel::unbounded();
        let (command_tx, commands) = async_channel::unbounded();
        let poller = Arc::new(Poller::new()?);
        let exit = Arc::new(ExitState::default());
        let reader = spawn_reader(
            pty,
            poller.clone(),
            output_tx.clone(),
            commands,
            exit.clone(),
            events,
            drain_on_exit,
        )?;
        let connection = Self {
            output,
            commands: CommandSender { tx: command_tx, poller },
            exit,
            metrics,
        };
        Ok((connection, output_tx, reader))
    }
}
```

```rust
impl winter::term_connection::Connection for ZedConnection {
    fn drain_into(&mut self, out: &mut Vec<u8>) -> bool {
        while let Ok(chunk) = self.output.try_recv() {
            out.extend_from_slice(&chunk);
        }
        self.exit.ended.load(Ordering::Acquire)
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.commands.send(PtyCommand::Input(bytes.to_vec()))
    }

    fn resize(&mut self, columns: i32, rows: i32) -> io::Result<()> {
        let (cell_width, cell_height) = self.metrics.get();
        self.commands.send(PtyCommand::Resize {
            columns: columns.clamp(1, i32::from(u16::MAX)) as u16,
            rows: rows.clamp(1, i32::from(u16::MAX)) as u16,
            cell_width,
            cell_height,
        })
    }

    fn exited(&mut self) -> bool {
        self.exit.ended.load(Ordering::Acquire)
    }

    fn close(&mut self) {
        let _ = self.commands.send(PtyCommand::Shutdown);
    }
}
```

`Terminal::release_pty_resources` keeps its existing 100 ms grace before
`kill_child_process`; `Engine::close` only asks the reader to stop. Do not put a sleeping thread
inside `Connection::close`.

### E.5 Resize and the pixel-size gap

Winter's `Connection::resize` deliberately takes cells, not pixels (ADR 082). A pty needs
`WindowSize { num_lines, num_cols, cell_width, cell_height }`. The bridge is the shared
`CellMetrics`:

- `Terminal::set_size(new_bounds)` computes columns/rows and writes
  `cell_width = new_bounds.cell_width()` and `cell_height = new_bounds.line_height()` into the
  shared `CellMetrics` before calling `engine.resize(columns, rows)`;
- `Control::resize` calls `ZedConnection::resize(columns, rows)`;
- `ZedConnection::resize` reads the just-written metrics and sends the full `WindowSize`.

This keeps one resize path (through the engine) and does not change Winter's trait. The
alternative — keeping a `PtySender::resize(TerminalBounds)` beside the engine — duplicates the
path and lets the two sizes disagree.

### E.6 Terminal integration

Builder, after `open_pty`:

```rust
let process = Arc::new(PtyProcessInfo::new(ProcessIdGetter::from(&pty)));
let metrics = Arc::new(CellMetrics::default());
let (connection, inject, reader) = ZedConnection::spawn(
    pty,
    metrics.clone(),
    events_tx.clone(),
    /* drain_on_exit */ true,
)?;
let mut engine = winter::embed::Engine::new(Box::new(connection), 80, 24);
engine.set_default_cursor_style(cursor_shape.into()); // PR 7
engine.set_alternate_scroll(matches!(alternate_scroll, AlternateScroll::On)); // PR 7
let terminal_type = TerminalType::Pty {
    resources: PtyResources::Active { metrics, reader },
    info: process,
};
let output = OutputFeed::Channel(inject);
```

`Terminal` stores `output`; a display-only terminal stores `OutputFeed::Queue(queue)` instead.
`ZedConnection::spawn` returns the injection sender as well as the connection, so `write_output`
can push external bytes into the same queue the reader uses. `PtyResources::Active` replaces
`PtySender` with the `metrics` and the reader handle; `Released` keeps the same meaning.

`Terminal` field changes:

- `term: Arc<AlacrittyTermLock>` becomes `backend: WinterBackend` (owns `Engine` and the last
  `Content`). `WinterBackend` exposes methods matching today's free functions, which keeps the
  diff in `terminal.rs` mechanical: `content`, `cells`, `selection_text`, `find`, `scroll`,
  `resize`, `cursor_blinking`, `working_directory`, `title`.
- `sync` starts with `self.backend.engine.pump()` and then rebuilds `last_content` from
  `engine.snapshot()`.
- `process_event(Wakeup)` still emits `Event::Wakeup`; the view's `render` calls `sync`, which
  pumps and snapshots. This preserves the existing batching and `yield_now` behaviour.
- `set_size` writes `CellMetrics` (the cell width and line height, clamped to `u16`) and calls
  `engine.resize`.
- `focus_in`/`focus_out` call `engine.focus(true/false)`, so a program that enabled DECSET 1004
  sees the editor's focus change.
- `input`/`write_to_pty` call `engine.write_bytes` when the terminal has a connection; display-
  only terminals keep their no-op behaviour.
- `release_pty_resources` calls `engine.close()` (the reader's `Shutdown`), then
  `info.terminate_child_process()` and the existing 100 ms `kill_child_process` timer; the
  reader handle is dropped with `PtyResources::Released`.
- `write_output` (external injection, ACP/REPL/tests) pushes into the same output channel the
  reader uses, then emits `Wakeup`. For `TerminalType::DisplayOnly`, the channel is the
  `winter::term_connection::Queue` handle.
- `replace_display_output` replaces the `Engine` with a fresh one over a fresh `Queue`, resets
  `last_content`, and feeds the bytes; this is the display-only analogue of today's new `Term`.
- `working_directory` reads `engine.working_directory()` first, then `PtyProcessInfo::current`;
  `record_cwd_change` stays for the breadcrumb history.
- `register_task_finished` gains a `terminal_exit_reported: bool` guard: the reader sends
  `ChildExit` once, and Winter's `Exited` event must not close the pane a second time.

### E.7 Display-only and headless

Both paths become simpler:

- `TerminalType::DisplayOnly`: `Queue` + `Engine`; `write_output` feeds the queue; `sync`
  pumps. No pty, no reader thread.
- `HeadlessTerminal` plain subprocess: the existing stdout/stderr pump task feeds the queue
  instead of locking and advancing the alacritty `Term`; it still reports `ChildExit` with the
  subprocess status.
- ACP, REPL and `agent_ui` call `write_output` unchanged.

### E.8 Tests

Current coverage in `crates/terminal`:

- `winter_backend` unit tests project bytes into cells, modes, cursor, vi, links and input
  encoding (`fed_bytes_become_cells_and_a_cursor`, `mouse_reports_match_the_zed_encoder`, …).
- The connection-level tests (`a_drained_connection_*`, `a_resize_carries_*`, `a_close_asks_*`)
  moved to Winter with the connection itself.
- Zed's real-pty tests (`test_basic_terminal`, `test_terminal_no_exit_on_spawn_failure`,
  `test_kill_active_task_on_completed_task_is_noop`) exercise `Session`, exit reporting and task
  completion end to end.
- Winter's own suite covers the pty, the exit watcher (`an_exit_without_output_wakes_the_host`)
  and the engine.

### E.9 Open issues

- **Kitty replies.** Resolved by construction: Zed now writes through `Session::write_reply`,
  which re-encodes input APCs for ConPTY.
- **OSC 52 queries.** `take_clipboard_content` is the set path; a query needs a host callback
  and a reply write. Add it to Winter before claiming clipboard parity.
- **Exit reporting.** Resolved: the engine emits `TerminalEvent::Exited`, and `Session` wakes the
  host when the ConPTY client exits without producing output (a duplicated process handle watched
  on its own thread).
- **Signal mask.** Resolved: `PtyCommand::signal_mask` carries it and `Pty::spawn` installs it
  around the fork. Zed only calls `SignalMask::current()` on the foreground thread.
- **Scrollback.** Resolved: `Engine::new_with_scrollback` takes the configured history size, and
  the Windows console host emits `CSI n S` when its screen scrolls so the host terminal keeps the
  rows that leave it.
- **Cells, modes, the selection and vi come from Winter.** `sync` builds `last_content` from
  `WinterBackend` — cells, cursor, modes, the scroll facts and the painted selection. Vi mode,
  its cursor, motions and the visual selection all run on the engine (`Engine::toggle_vi_mode`,
  `vi_motion`, `vi_start_selection`, `vi_extend_selection`); the painted cursor follows the vi
  cursor while vi is on. Selection text is computed by `Engine::selection_text` on first request
  and cached. The gesture is Winter's; hover is derived from the engine's link detection.
- **Vi blockwise selection is not ported.** `v` and `V` start simple and line visual selections
  on the engine, but a blockwise (`Ctrl-v`) selection has no `Engine` entry point because Zed
  does not use one.
- **Search.** Ported: `Engine::find_with` (and `SearchHandle::find_with`) run a host-supplied
  matcher over the joined document and return document-coordinate matches. Zed compiles its own
  smart-case regex and maps the matches back to grid points, so regex and case behave as they did
  on alacritty. `find_in_rows` still answers literal queries for hosts that want that.
- **Hyperlinks.** `Engine::link_at_with` resolves OSC 8 hyperlinks itself and hands the logical
  line's text to the host matcher for URLs and the configurable `path_hyperlink_regexes`; the
  hovered word and navigation target derive from that result. The projection also copies each
  run's OSC 8 hyperlink onto its cell, so the view underlines and click-opens them.
- **Vi mode.** Ported. Under the feature, `toggle_vi_mode`, `vi_motion`, `vi_goto_point`,
  `vi_scroll` and `vi_extend_selection` drive Winter's own `ViCursor` — navigation,
  whitespace-word, bracket, paragraph and viewport motions, visual and linewise selection, and
  copy — and the alacritty vi helpers are compiled out. Blockwise selection is not used by Zed
  and is not ported.
- **Selection gesture.** Winter now owns the mouse gesture. A simple, word or line selection
  is seeded with its kind and half-cell side, and each drag step re-expands the same way
  alacritty's `to_range` does — word drags stay word-wise, line drags line-wise — which a
  differential test holds equal.
- **Mouse reports.** Under the feature the engine encodes press, release, drag, hover and wheel
  reports (`Engine::mouse`) for every tracking mode in the default, SGR and UTF-8 formats; a
  differential test holds the bytes equal to Zed's encoder with each modifier set. A multi-line
  wheel turn is sent one notch per event, and Zed's bytes remain the fallback when the engine
  declines an event.
- **Default backend.** Winter is the only backend; `alacritty_terminal` is no longer a
dependency. The terminal suite runs 96 tests.
- **Focus, paste and alternate scroll.** `Engine::focus` reports changes and returns the bytes it
  sent, `Engine::paste` filters the clipboard text and adds the bracket frame, and a wheel turn on
  the alternate screen goes through `Engine::mouse`. Paste therefore applies Winter's filter
  (control codes dropped, line endings normalised to CR), a deliberate change from Zed's simpler
  one, and alternate scroll follows DECCKM (SS3 in application-cursor mode, CSI otherwise). Zed's
  bytes remain the fallback when the engine declines.
- **Keyboard encoding.** `try_keystroke` maps a GPUI keystroke to `winter::input::Event` and lets `Engine::key` encode it, keeping the handled decision, the
  input log and the cwd-boundary bookkeeping in Zed; a printable key still arrives through the
  text-input path. A few classes stay on `to_esc_str`: Shift+Enter, because Zed sends a line feed
  where Winter sends a carriage return; Ctrl+Alt on a character, which is an AltGr layer; and
  Alt+Shift on a non-letter, where the two encoders pick a different shifted character. A
  differential test compares the full key matrix in the three input modes.
- **Editor operations.** `clear_saved_screen`, `shrink_to_used`, alternate-scroll and default
  cursor style are Winter additions (PR 7); without them Zed keeps a small amount of buffer
  surgery in its adapter, which the design wants to avoid.
- **Scrollback memory.** `Control::new_with_scrollback` (PR 4) is a prerequisite for honouring
  `TerminalSettings::max_scroll_history_lines`; until then the default is a visible change.
- **Per-cell granularity.** `grid::RunSnapshot` gives a run's text and its cell count, so the
  projection rebuilds cell boundaries from Unicode widths: combining marks attach to the cell
  before them and a wide character gets a spacer after it. A snapshot with per-cell entries
  would remove the reconstruction.
- **Images and hyperlink hover.** `Content.images` and `Content.last_hovered_word` are not
  projected; sixel/kitty bands and the hovered-word range are still Zed's to derive or Winter's
  to expose.
