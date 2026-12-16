# Minitui

Minimal plumbing for implementing a safe TUI in Rust with [ratatui](https://ratatui.rs) and [crossterm](https://github.com/crossterm-rs/crossterm): the parts every TUI app needs but none of them is about.

Not a framework: there is no app trait and no run loop. Each app keeps its own event loop and draws its own views; minitui only makes sure the terminal comes back in one piece.

## Features

- **TerminalGuard**: raw mode, alternate screen and a hidden cursor for the guard's lifetime, plus optional kitty keyboard protocol flags. The terminal is restored on drop, when setup fails partway through, and from a panic hook
    - every setup step that succeeded is undone if a later one fails, so a failed start never strands the shell in raw mode
    - teardown is idempotent: the panic hook and the unwinding `Drop` don't both undo it
    - the panic hook is installed once per process and chains to the previous hook; outside a guard's lifetime panics print as usual
    - only one guard can be alive at a time (a second `build()` fails with `ErrorKind::AlreadyExists`)
- **PanicPolicy**: which panics may tear the terminal down
    - `Always` (default): any panic on any thread restores the terminal before it is reported
    - `UiThreadOnly`: only a panic on the thread that built the guard does; a worker's panic is held (`held_panics` / `take_held_panics`) so the UI can show what died and the app can print it once the terminal is restored
- **on_panic**: a callback run from the panic hook, typically the app's quit path, so other threads stop drawing on a restored terminal
- **tui_active / eprintln_safe(!)**: keep stray stderr output and log echo off the TUI while it is up
- **capture_stderr**: everything written to stderr while the guard is alive becomes lines of a `LogBuffer` instead of smears on the screen, for an app that had its `eprintln!`s before it had a TUI
    - file descriptor 2 itself is redirected (into a pipe a thread reads), so it covers the app's own prints, the crates it uses, C libraries and child processes, with no call site changed
    - stderr is the shell's again as soon as the terminal is restored: by drop, by the panic hook before the report is printed, by the signal handler before the process dies. A child that still holds the pipe never delays that
    - a line's level is read off its first word (`LogLevel::of_line`: `error:`, `[WARN]`, `thread '…' panicked at`) or by the app's own `stderr_levels`; escape sequences and control characters are left out, a line redrawn in place with `\r` shows its last state
    - the lines stay in the buffer, never echoed, for the app to print again once the terminal is back
    - what it cannot save: the last words of a process that aborts (a stack overflow, a panic within a panic) go down with the pipe
- **restore_terminal**: leave TUI mode early, e.g. from a signal handler that is about to exit
- **SignalHandler**: SIGINT, SIGTERM, SIGHUP and SIGQUIT (configurable) on a listener thread: miniappkit's, which daemons and CLIs share, with the terminal restored before it ends the process
    - with an `on_signal` callback, the first signal goes to the app's quit path, which drops the guard and does its own cleanup
    - a second signal while that shutdown is still under way restores the terminal and terminates the process by the signal's default action (turn off with `force_on_repeat(false)`)
    - without a callback, the first signal already does that, so a `kill` never leaves the shell in raw mode with the alternate screen up
    - raw mode turns off the terminal's own signal keys: Ctrl-C and Ctrl-\ arrive as key events, so the app's key map still handles them. These signals come from outside: `kill`, systemd, a dropped SSH session (SIGHUP)
    - installed once for the rest of the process: signal-hook can't give a signal back to its default disposition, so the listener is never stopped
- **HelpPopup**: a help overlay, rendered over the whole frame
    - pre-formatted help text (`HelpPopup::new`), or a key / description table with styled keys lined up on the widest key (`HelpPopup::from_rows`); an empty key continues the row above
    - sized to its content plus the block's actual borders, padding and titles, centered, capped to the screen, cells beneath cleared
    - `title`, `style`, `footer` (notes after a blank line), or a whole custom `block`
    - scrollable when taller than the screen: rendered through a `Scroll` that the keys move, with `lines a–b of N` in the bottom border; or a bare `scroll(rows)`, with `overflow(area)` telling how far
- **wrap_lines**: how many rows a text takes word-wrapped to a width, counted by ratatui's own wrapper (so it can't disagree with the rendering), for sizing popups
- **range_label**: `rows 21–40 of 300` for a title
- **ellipsize_start / ellipsize_end**: fit a string into a number of columns with a leading / trailing `…`; display width aware (CJK and emoji take two columns), borrowed when it already fits
- **Visible**: text that came from outside (a file under suspicion, a path) shown as it is
    - ratatui drops control characters silently: an escape sequence loses its ESC and leaves its tail as if it were text. Here a C0 control is `^[`, DEL `^?`, and a C1 control, a bidirectional control (Trojan Source), a line separator or an invisible character (zero-width space and joiners, soft hyphen, BOM, the fillers, the tag characters) `<U+202E>`, each in a style of its own
    - tabs run to the next stop in display columns (every 4th unless set), a line's closing `\r` is dropped
    - `lines(text, styles)`: the text's lines, styled by byte ranges in order as a lexer gives its tokens, a glyph a glyph whatever token it is in; `line` for a path or a name, `plain` for a string (borrowed when nothing in it needed showing)
- **Lang / Syntax / Token**: source text in colours, the lexer `Visible::lines` is styled by; from the file viewers of two apps, which each had half of it
    - `Lang::of(path)` by the extension, `lang.tokens(text)`: byte ranges in order with what each is (`Syntax`), from a `&str` or from bytes that may not be UTF-8; what lies between them is plain. Never fails: an unclosed comment or string runs to the end
    - PHP as PHP reads it: the HTML outside its tags passed through; comments, strings with the variables they interpolate, heredoc and nowdoc, backticks (a shell command, in a colour of its own), variables, keywords, casts, constants, numbers, a name called as a function, and what follows `__halt_compiler();` as never run
    - CSS: comments, strings, at-rules. JavaScript: comments and strings, a regular expression stepped over. Perl: comments, POD, strings, what follows `__END__`
    - `Syntax::style()`: the colour of each kind; `Token::styles(&tokens)` hands them to `Visible`. An app with a lexer of its own (a scanner showing what it saw) answers in the same `Token`s, with kinds for markup, white space and punctuation, and `Syntax::php_word` for a name's keyword or constant
- **FileRead / FileContent / FileText**: a file read for such a viewer, once the app has opened it; from the file viewers of two apps, which each had the cap, the probe and the read
    - `FileRead::new().read_file(&file)`: a regular file only, asked of the descriptor and so of what was opened, whatever opened it: a FIFO swapped in for a file never holds a key and a device is never read. `NotRegular` names what was there (`a FIFO, not a regular file`), also for an app wording its own refusal from an `lstat`. The metadata of the opened file comes back with what was read
    - at most a cap of it (1 MiB unless set); whether there was more is asked of the read, by one byte past the cap, not of a size taken earlier
    - a NUL among the first bytes (8 KiB unless set) makes it binary: named by its magic (`ZIP archive`, `PNG image`, `ELF executable`, else `binary data`) and not shown
    - `FileText`: the bytes and whether they were cut; `utf8()` when all of it is, `lossy()` with `U+FFFD` for what is not, `latin1()` a character a byte. A character the cap fell inside is left out, not shown as a replacement character the file does not have
    - the open stays the app's: which names it may be asked for, and how one is reached without following a link the file's owner put there, depend on where its paths come from
- **LineEditor**: a single-line text editor for prompts
    - ← → Home End, Ctrl-← / Ctrl-→ (or Alt-) by word, Backspace / Delete, Ctrl-Backspace / Ctrl-Delete a word
    - readline: Ctrl-A / E / B / F / H, Alt-B / F by word; kills Ctrl-U / K / W, Alt-D, Alt-Backspace, and Ctrl-Y puts the last one back
    - moves and deletes by grapheme: an accented letter, a flag or a ZWJ emoji is one step
    - other Ctrl / Alt chords are ignored, never typed as their bare letter; Ctrl+Alt (AltGr on some layouts) is text
    - `handle_key` returns `Changed` / `Handled` / `Ignored`: Enter, Esc, Tab, Ctrl-C are left to the prompt
    - renders as one line that scrolls sideways by display columns to keep the cursor in view; `secret(true)` masks the text with `•`; `insert` takes a bracketed paste
    - `cursor_column` for apps that show the terminal's own cursor instead of the highlighted cell; `idle_line` for an unfocused field; `take` / `clear` after a submit
- **InputDialog / ConfirmDialog**: modal prompts over the app's own state (what the text or the `y` means stays with the app)
    - input: title, prompt (any number of lines), the editor, an optional `[x]` checkbox, and the validation error in place of the key hint
    - confirm: title, message, the equivalent command in yellow, `y confirm · n / Esc cancel`; `confirm_answer(key)` maps the keys (no Enter-to-confirm, no held-down repeat)
    - sized to their text with a minimum width (64 / 40, without `clamp`, which panics on a narrower terminal), centered, capped to the screen, and tall enough that every wrapped line shows
- **Form**: a modal form of labeled fields: text (a `LineEditor`), checkbox, choice
    - Tab / ↓ and Shift-Tab / ↑ move the focus; Enter submits from any field (a checkbox too: it doesn't toggle); Esc cancels; Space toggles, ←→ choose
    - optional Submit / Cancel buttons in the focus ring; `handle_key` returns `Changed` / `Handled` / `Ignored` / `Submit` / `Cancel`
    - the app's note ("resolving…", the last submit's result) below the fields; the validation error in place of the hint, cleared by the next change; `fail(field, error)` also focuses the field
    - fields by index with typed accessors (`text`, `checked`, `selected`, `editor_mut`); unfocused text fields show their start, cut with `…`
    - sized to its fields, centered, capped to the screen; fields that don't fit the height show a page at a time around the focus
- **ListCursor**: the selection and scroll offset of a list or table, kept across frames
    - `window(len, rows)` before rendering: clamps the selection, scrolls just enough to show it (the last page always full), returns the rows to format; `selected_in_window`, or `list_state` / `table_state` to render the whole list
    - `nav(len).key(key)`: ↑ ↓ Home End, PgUp / PgDn by the rows of the last draw less one; modifier chords are left to the app; `Moved` / `Handled` / `Ignored`
    - `nav(len).wrap()` wraps single steps around; `nav(len).selectable(|i| ..)` skips separators and headings, and `window_selectable(len, rows, |i| ..)` brings those directly above the selection into view with it
    - `clamp(len)` after a delete; `reselect(found, len)` keeps the selection on its item across a refresh or a re-sort, and says when the item is gone
- **Scroll**: the offset of a view taller than its area, kept across frames
    - `window(len, rows)` before rendering: clamps the offset so the last page is full, returns the lines to show; `label(what)` for the title when it overflows
    - `key(key)`: ↑ ↓ Home End, PgUp / PgDn by the rows of the last draw less one, never past the end (so ↑ moves at once); `key_with(key, KeyModifiers::SHIFT)` for a detail pane beside a list
    - sideways too: `window_cols(width, cols)` keeps the widest line's end at the right edge at the furthest; `key_sideways(key)` moves ← → by half the width, apart from `key` since many apps take ← for going back; `reveal(line, cols)` brings a search's match into view, a third of the way down the page
- **TextView**: text in a `Scroll`ed view, optionally word-wrapped (scrolling by wrapped rows); only the lines in view are handed to the renderer; `lines a–b of N` in the bottom border when it overflows
    - `TextView::of(&lines)` for a text the app keeps (a file in a viewer): the lines borrowed, `.layout(&layout)` a `TextLayout` that keeps the wrapped rows and the widest line between frames, `.search(&search)` the matches marked in the lines in view only
    - `sideways(true)`: lines wider than the view scroll sideways instead of being cut, by display columns (a wide character cut in two shows as spaces), with no limit on a line's length; the border adds `cols a–b of N`
    - `line_numbers(true)`: the lines numbered in a dim gutter that stays put sideways; a wrapped line is numbered on its first row
- **TextSearch**: a search in the text of such a view, as `less` has it
    - the text typed in a `Filter` (`/`, Enter keeps it, Esc drops it), searched again on every key; case-blind in ASCII until a capital is typed; found in the lines as shown, across their spans, up to a cap (10,000) so one letter in a megabyte returns
    - `step(1)` / `step(-1)` for `n` / `N`, around the end; the current match brought into the view's `Scroll`: sideways by its columns, or by its row in a wrapped line
    - `marked(&lines)`: the lines for the `TextView` with every match in one style and the current one in another, over the text's own; spans borrowed, only the lines with a match cut up
    - `bar()`: the `FilterBar` with `3 of 17`; the text stays the app's, handed in where it is needed
- **CanvasView**: a whole layout drawn on an off-screen buffer as tall as it needs, the rows in view copied into the frame, so panels of charts and tables scroll by line however small the terminal
- **LogBuffer / LogView**: a log pane
    - `LogBuffer`: the last N messages, each with its time and level (critical … trace, syslog's plus trace), pushed from any thread (`log.warn(..)`, `log.push(level, ..)`); optionally echoed to the shell (stdout or stderr) while the TUI isn't up, so setup messages stay visible
    - `LogView`: the newest messages, one line each, `time LEVEL: message` styled by level (or the app's own `format`), the time as date + time, time only, none or a `DateFormat` of the app's (`Stamp::Layout`), in UTC or at an `offset` (`UtcOffset`; the system's time zone with the `local` feature); only the lines in view are formatted
    - `LogScroll`: follows the newest line until moved up, then stays on the lines it shows while new ones arrive and old ones drop out; End (or ↓ back to the bottom) follows again; `lines a–b of N` in the border while scrolled up
    - `LogSink` (feature `log`): a `log` crate backend feeding a `LogBuffer`
- **StatusBar**: the bottom line
    - `StatusBar`: a status on the left, one on the right sized to its text, and the key legend in between; when narrow the hints give way first, then the left, and the right is cut last
    - `KeyHints`: `(key, what it does)` pairs, keys in bold; only whole hints are shown, the rest dropping out from the end with an `…` in their place
    - `Toast`: a one-shot message styled by its level, kept until replaced or cleared, or lapsing after a set time
    - `Prompt`: an inline y/N question that takes the whole line: `y` goes ahead, any other key cancels (so a double tap of the key that asked can't confirm), and unanswered it lapses after 5 s
    - `pill`: ` text ` in a style, for markers like ` ⏳ working… `
- **TimeChart**: time series as braille lines
    - `Trace`: a line of `(seconds before now, value)` points, borrowed or owned, or of samples taken at a fixed interval; a NaN value is a gap rather than a line bridging it, and a lone point between gaps still shows
    - `TimeChart`: traces from `-span` (or the oldest point) to now; y from 0, a set floor or the lowest value in view, up to a set top or the peak in view with head room, optionally rounded up to a nice 1/2/5 figure (`nice_ceil`); labelled at the bottom, middle and top, x as `-1m`, `-30s`, `now`, both formats replaceable; the traces' names and latest values in the top border instead of ratatui's legend box
    - `braille_spark`: a sparkline in a string, two values a cell, a trickle always visible
- **ColumnTable**: a table whose columns fit the width
    - `Column`s with a `Width` (`Fixed`, `Fit { min, max }` to the header and the rows in view, `Fill { min }` sharing what is left) and a priority: when they don't all fit, the lowest go first (the rightmost among equals), and the bottom border says how many columns are hidden
    - each cell a styled `Line`, cut to its column with an `…` at its end or, for paths, its start (`Cut::Start`); `right()` for numbers, header too
    - rows formatted only for the rows in view, from a `ListCursor`; `TableRow::heading` for a line across the columns (a group's heading), `style` for a whole row; `rows a–b of N` in the bottom border when they don't all show
    - `Sort`: the column and the direction, marked ▲ / ▼ in the header (the header keeps room for the marker, so the columns don't move with the sort); `first` for the first sortable column, `step` to the next one in its first direction (`descending_first` for counts), `reverse`, and `apply` / `cmp_opt` to compare (no value last either way). The keys are the app's
- **GridTable**: a table that states its own width, where `ColumnTable` is given one; from mping-rs's target table
    - a `Width::Fit` column (`Width::CONTENT` for one without bounds) is as wide as its header and any row it has been given, measured in display columns, and stays that wide when the row is gone: the table doesn't twitch as its numbers change. `GridState::reset_widths` forgets
    - `measure(&mut state)` before the layout is made: how wide the table wants to be, its block included, so the panes beside it take what is left
    - `GridState`: the selected row and the scroll offset (a `ListCursor`, with its keys and moves), the selected column (`next_column` / `previous_column` stop at the ends; `key` takes ← → with the cursor's keys) and the widths; the row highlighted across, the column down its rows
    - the rows come formatted: all of them, or with `windowed(len)` only those `GridState::window` says are in view, for a list of thousands formatted outside the draw
    - a scrollbar over the block's right border when the rows don't all show, at the selected row's place; `rows a–b of N` in the bottom border on request
    - the rest is `ColumnTable`'s: `Column`, `TableRow` (headings, row styles), the `Sort` marker, and a table too wide for its area leaving out columns by priority and saying so
- **TabBar**: a row of tabs, each the app's own line (a count or a badge in its own style), the selected one highlighted, ` │ ` between; too narrow for them all, the selected one alone as `‹ plugins 24 › 2/7`; `tab_step` moves through them wrapping
- **Filter / FilterBar**: a list's filter typed as you go
    - `Filter`: the text in a `LineEditor`, and whether it is being typed; `start` on the app's key (`/`), Enter keeps the filter (`Done`), Esc drops it (`Cleared`), an edit is `Changed`; keys that aren't editing keys (↑ ↓ PgUp PgDn) come back `Ignored`, so the list moves while the filter is typed; `set` gives it a text the app chose (a jump from another view to the rows one value has), as if typed and kept. What the text matches stays with the app
    - `FilterBar`: `filter > text` in one row (the cursor cell while typing), `shown of total` on the right where the whole text leaves room; nothing for a filter neither typed nor set
- **FilterTerm / Cmp**: what such a filter's text asks, word by word; from the filters of two apps, which read the same shape each with its own fields
    - `FilterTerm::read("p:akismet<5.0")`: the scope before the first `:`, the text looked for, and a comparison (`<`, `<=`, `>`, `>=`, `=`) with what it is against; each part optional, nothing copied. `FilterTerm::words(text)` for a filter whose every word must hold
    - what a scope names and what a bound is a bound of (a version, a level) stay with the app. A word that is none of its scopes is read again with the colon in its text (`unscoped`); one whose value has signs in it is there as it stands (`value`), and as it was typed (`word`)
    - `whole()`: the value after an `=` that begins it, `r:=wso-shell` for the whole of a field; `is_open()`: a scope or a comparison with nothing after it yet, for a list that should not empty between two keys
    - `Cmp::holds(ordering)` / `admits(&value, &bound)`: whether the bound is met; `Cmp::strip` reads a sign off the start of a text
    - `contains_folded(text, word)`: a lowercase word found in a text in any case, without a copy of the text for an ASCII word: the plain word of a filter asked of every row
- **hbar**: `value` of `max` as a horizontal bar in eighth blocks (`██▋`), a value above zero always at least `▏`: a distribution's rows
- **Gauge / Levels**: a share of a whole on one line, `ring      ▕██████▋     ▏  57.3%  1.2 G of 2.1 G`
    - `Gauge`: a label in a column of its own, the bar, the percentage and a text; the bar takes what the row leaves (or a set width), in eighths between `▕ ▏`, or in whole cells over a track (`[████░░░░]`); a share that isn't known keeps its place as an empty bar and a `–`
    - `Levels`: a warning level and a bad one, and the style of a value by where it lies (green, yellow, red, or the app's); the bad level below the warning one for a value that is worse the lower it is. Colours a gauge by how full it is, or any number on its own
- **fit_line**: a styled `Line` cut to a width at either end (`Cut`), as `ellipsize_end` / `ellipsize_start` cut a string
- **Event loop**: pieces, not a loop
    - `Waker`: any thread (a data thread, the signal callback) asks the render loop for a frame now; the loop waits on it with its heartbeat as the timeout, and a burst of wakes makes one frame
    - `Input`: the terminal read on a thread of its own, its events handed over through the `Waker`, so one wait covers keys, wakes and the heartbeat; napping when there is no usable terminal instead of spinning a core
    - `next_event` / `next_key`: poll and read for a single-threaded loop, skipping key releases but keeping a held key's repeats
    - `is_ctrl_c`: raw mode delivers Ctrl-C as a key
    - `DrawErrors`: a frame that fails to reach the terminal is counted rather than ending the run; reports for the first failure, every 30th and the recovery, ready for a `LogBuffer`; optionally gives up after so many in a row
- **Layout**
    - `centered_rect`: an area of a given size centered in another, capped to it
    - `Split`: two panes side by side (or one above the other), the first one's share in percent moved a step at a time by Ctrl-← / Ctrl-→ (Ctrl-↑ / Ctrl-↓) within bounds; optionally neither pane smaller than so many cells while there is room for both; an app with several kinds of view keeps one for each, so each keeps the share the user gave it
    - `Breadcrumb`: a header row: the app's name as a badge, then the trail cut from its start so its most specific end stays in view; `leaf()` is the last segment, for the view's title
- **copy_to_clipboard**: a text onto the clipboard by OSC 52, the escape sequence that asks the terminal to do it
    - it works where the app has no display and no clipboard tool, through SSH: the clipboard is the one of the machine the terminal runs on
    - where the terminal allows it: most do as they come, iTerm2 and xterm by a setting, tmux with `set -g set-clipboard on`; a terminal that will not ignores it, and none answers, so the app can say it asked
    - at most `OSC52_MAX_BYTES` (74 991) of text, the longest sequence xterm takes; `osc52` gives the sequence itself
- **Testing**: `render_buffer` draws a widget on a buffer of a given size; `render_stateful_buffer` a stateful one, leaving its state as the draw left it; `buffer_rows` / `buffer_text` read a buffer (that one, or a `TestBackend`'s) back as text, skipping the cell a wide character hides so a row reads the way it shows
- Popup titles are given bare (`"keys"`, `"destroy"`) and shown padded with a space on either side

## Installation

Add this to your `Cargo.toml`:

```toml
[dependencies.minitui]
git = "https://github.com/Ukko-Ylijumala/minitui-rs"
version = "0.1"
```

Releases are tagged `vX.Y.Z`; use `tag = "v0.1.17"` instead of `version` to pin one exactly.

Features: `log` adds `LogSink`, a backend for the `log` crate (`features = ["log"]`); `local` turns on [timesince](https://github.com/Ukko-Ylijumala/timesince-rs)'s feature of that name, the system's time zone for a log's times (`UtcOffset::local()`, Unix).

The times and durations minitui writes are timesince's, which is re-exported as `minitui::timesince`: `DateFormat` and `UtcOffset` for a `LogView`, `DurationFormat` for an app's own uptimes and ETAs, without a second line in `Cargo.toml`.

minitui's API uses ratatui and crossterm types (`Terminal`, `KeyboardEnhancementFlags`), so the app must depend on the same versions: ratatui 0.30 and crossterm 0.29.

Requires Rust 1.88 or newer.

## Basic Usage

```rust
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::event::KeyboardEnhancementFlags;
use minitui::{
    PanicPolicy, SignalHandler, TerminalGuard, eprintln_safe, take_held_panics, tui_active,
};

static QUIT: AtomicBool = AtomicBool::new(false);

fn main() -> std::io::Result<()> {
    // before the guard: a signal from here on can't strand the terminal
    SignalHandler::builder()
        .on_signal(|_| QUIT.store(true, Ordering::Release))
        .install()?;

    let mut guard = TerminalGuard::builder()
        .keyboard_enhancement(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        .panic_policy(PanicPolicy::Always)
        .on_panic(|_| QUIT.store(true, Ordering::Release))
        .panic_prefix("myapp")
        .build()?;

    // check tui_active() too: the panic hook may have restored the terminal already
    while tui_active() && !QUIT.load(Ordering::Acquire) {
        guard.term.draw(|frame| { /* ... */ })?;
        // poll and handle events ...
    }

    drop(guard);
    eprintln_safe!("printed only now that the terminal is back");
    for p in take_held_panics() {
        eprintln!("myapp: {p}");
    }
    Ok(())
}
```

`TerminalGuard::new()` builds one with the defaults: no keyboard flags, `PanicPolicy::Always`, panics reported by the previous hook.

A panic report goes to the previously installed hook (std's, by default) unless `panic_prefix` is set, in which case it is printed as `"{prefix}: {info}"`.

`SignalHandler::install()` installs one with no callback: any of the four signals restores the terminal and terminates, which is the minimum for an app with no quit path to wire in. `.signals([Signal::Terminate, Signal::Hangup])` narrows the set.

The help popup and text fitting, inside `guard.term.draw(|frame| ...)`:

```rust
use minitui::{HelpPopup, ellipsize_start};
use ratatui::style::{Color, Style, Stylize};

static HELP_TEXT: &str = "  q    quit\n  h    this help";
static HELP_ROWS: &[(&str, &str)] = &[("q", "quit"), ("h / F1", "this help")];

// pre-formatted text in the default "keys" box
frame.render_widget(HelpPopup::new(HELP_TEXT).style(Color::Cyan), frame.area());
// or a table, with a footer, scrolled by a Scroll (help_scroll.key(key) in the key handler)
let help = HelpPopup::from_rows(HELP_ROWS, Style::new().bold()).footer("press any key".dark_gray());
frame.render_stateful_widget(help, frame.area(), &mut help_scroll);

// a breadcrumb that keeps its most specific end
let trail = ellipsize_start("tank/data/home/user/projects", area.width as usize);
```

A prompt: the app keeps the editor (and what the text is for), the dialog only draws it:

```rust
use minitui::{Answer, ConfirmDialog, EditOutcome, InputDialog, LineEditor, confirm_answer};

// drawing
let dialog = InputDialog::new("rename", "new name for tank/data:", &editor).error(error.as_deref());
frame.render_widget(dialog, frame.area());

// a key
match editor.handle_key(key) {
    EditOutcome::Changed => error = None,
    EditOutcome::Handled => {}
    EditOutcome::Ignored => match key.code {
        KeyCode::Enter => match validate(editor.text()) {
            Ok(action) => /* open a ConfirmDialog for it, or run it */,
            Err(e) => error = Some(e),
        },
        KeyCode::Esc => /* close */,
        _ => {}
    },
}

// the confirmation
frame.render_widget(ConfirmDialog::new("destroy", "Destroy 'tank/data'?").command("zfs destroy tank/data"), frame.area());
match confirm_answer(key) {
    Some(Answer::Yes) => /* run it */,
    Some(Answer::No) => /* close */,
    None => {}
}
```

## Examples

`guard_demo` checks the guard, the signal handler, the help popup and the dialogs by hand in a real terminal (`cargo test` has no tty):

```sh
cargo run --example guard_demo            # PanicPolicy::Always
cargo run --example guard_demo -- held    # PanicPolicy::UiThreadOnly
cargo run --example guard_demo -- bare    # SignalHandler without a callback
```

Keys: `p` panics on the UI thread, `w` on a worker thread, `e` has a worker write to stderr (the lines must show in the log pane and nowhere else), `h` toggles the help popup (↑ / ↓ scroll it in a small terminal), `i` opens an input dialog (Tab masks the text, Enter asks for confirmation), `q` quits. The shell must come back clean after each, with the panic report on it. `kill <pid>` (the pid is shown on screen) quits through the callback, or in `bare` mode restores the terminal and dies by the signal.

## License

Copyright (c) 2026 Mikko Tanner. All rights reserved.

License: MIT OR Apache-2.0

## Contributing

Contributions are welcome! Please feel free to submit a Pull Request.

## Version History

- 0.1.17: A frame of a large text by its view
    - `TextView::of(&lines)`, `TextLayout`, `TextView::layout` / `search`: a file kept by the app is borrowed, what is counted of all its lines (wrapped rows, the widest) is kept between frames, and a search's matches are marked in the lines in view. 30,000 lines wrapped: 40 ms a frame to 0.1 ms
    - `ViewWrap`: what a `TextSearch` is told of its view; `None` and `Some(cols)` as before, `.layout(&layout)` to read a wrapped match's row off the layout (a typed key: 41 ms to 1 ms); `TextSearch::marked_line`
    - `Stamp::format_at` in one step; `TimeChart` draws and scales only the points on its axis
- 0.1.16: Fixes from an audit
    - `TextSearch`: no panic in a wrapped view when a match follows a no-break or other wide space; `marked` walks a line's matches and spans together (10,000 matches in 100,000 spans: 1.7 s to 1.7 ms a frame)
    - `ellipsize_start`, `ellipsize_end`, `fit_line`: never wider than asked, by whole grapheme clusters (an emoji with a variation selector is two columns, one piece); tab stops in `Visible` and the stderr capture by the same measure
    - `TerminalGuard`: a guard whose terminal was already given back no longer tears the next one down when it is dropped; `restore_terminal()` is one at a time and `tui_active()` true until the terminal is back; no abort when a panic report cannot be written
    - the stderr capture keeps reading (and dropping) what a child process that outlives it writes, so the child is not killed by `SIGPIPE`; three-byte escapes (`tput sgr0`) are left out whole
    - `Scroll::label` / `reveal` with an offset set past the end; a wrapped `TextView` under three columns; `LogView` shows a message's line breaks and tabs as spaces
    - the JavaScript lexer is linear on a line of `=/[` (12 s to 0.09 s for 256 KiB) and reads a regular expression after `return`, `typeof`, `case` and the like
    - `TimeChart`: an infinite value is a gap; a span no `Duration` holds is drawn
    - `Toast::remaining` is `None` once lapsed; dialogs taller than the screen keep their last lines; `HelpPopup` as wide as its title; a `Gauge` label cut to its column, `-0.0` shown as `0.0%`; tables with room for the header only make and count no row
    - `FileRead` reads a binary file no further than its probe
- 0.1.15: The signal listener is shared
    - `SignalHandler` is miniappkit's listener thread with `restore_terminal` as its `before_exit` hook; `Signal` and `SignalBuilder` are re-exports, and no caller changes
- 0.1.14: Headings above the selection scroll into view
    - `ListCursor::window_selectable`: `window` for a list with rows that can't be selected (separators, headings): those directly above the selection come into view with it. With the offset kept across frames nothing else scrolled them back, as nft-browser's port showed
- 0.1.13: A table that states its own width
    - `GridTable`, `GridState`, from mping-rs's target table: columns as wide as their content has ever been and never narrower again, `measure` before the layout so the panes beside it take the rest; a row and a column selected, a scrollbar over the border, the rows formatted beforehand (all, or `windowed` those in view). Too wide for its area it gives way as a `ColumnTable` does, by the same code
    - `Width::CONTENT`, a fit column without bounds; `TableRow::cells`
- 0.1.12: A filter's words, and a file read for a viewer
    - `FilterTerm`, `Cmp`, `contains_folded`: a filter's word read into the scope it names, the text looked for and a comparison with what it is against (`p:akismet<5.0`, `r:=wso-shell`, `s>=4`), from the filters of two apps; what a scope and a bound mean stays with the app
    - `FileRead`, `FileContent`, `FileText`, `NotRegular`: a file the app has opened, read for a viewer: a regular file only (asked of the descriptor), at most a cap of it, a binary one named by its magic and not shown, the text as UTF-8 where it is; from the file viewers of the same two apps. The open stays the app's
- 0.1.11: Source text in colours
    - `Lang`, `Syntax`, `Token`: lexers for PHP (with the HTML around it), CSS, JavaScript and Perl, from the file viewers of two apps, which each had half; one set of kinds and one table of colours, also for an app with a lexer of its own. `strum` becomes a direct dependency (it was ratatui's already)
- 0.1.10: Times by timesince, a gauge and a text search
    - dates, times and durations are written by [timesince](https://github.com/Ukko-Ylijumala/timesince-rs) (0.3.5, without its serde feature), re-exported as `minitui::timesince`; minitui's own calendar code is gone. `Stamp::Layout(DateFormat)` for a log's times in a layout of the app's, `LogView::offset(UtcOffset)` for an offset from UTC, feature `local` for the system's time zone. `Stamp` has a variant more, so a `match` over all of them needs an arm; a time before 1970 is its own date, where it was the epoch
    - `Gauge` and `Levels`: a label, a bar, the percentage and a text on one line, coloured by a warning level and a bad one
    - `TextSearch`, from the file viewers of two apps: a search in a `TextView`'s text as `less` has it, every match marked and the current one apart, `n` / `N` bringing each into view
    - `render_stateful_buffer`: a stateful widget on a test buffer
- 0.1.9: A filter the app sets
    - `Filter::set`: the filter's text given by the app, as if typed and kept with Enter, for a jump from one view to the rows one value has in another; control characters left out, as from a paste
- 0.1.8: A captured stderr, visible text and the clipboard
    - `GuardBuilder::capture_stderr` / `stderr_levels` and `LogLevel::of_line`: stderr into a `LogBuffer` while the guard is alive, by file descriptor, back before a panic report or a last word is printed; for an app that prints its diagnostics from more places than anyone would rewrite. `rustix` becomes a direct dependency (it was crossterm's already)
    - `Visible`, from wp-scanner's file viewer: tabs to their stops, control characters, bidirectional overrides and invisible characters as glyphs, styled by a lexer's byte ranges
    - `copy_to_clipboard` and `osc52`: the clipboard by OSC 52, through SSH
- 0.1.7: Sideways scrolling and line numbers
    - `TextView::sideways` and `Scroll::window_cols` / `key_sideways` / `by_cols` / `reveal` / `label_cols`: text whose lines are longer than any terminal, a search's match brought into view; first for wp-scanner's file viewer
    - `TextView::line_numbers`: a gutter that stays put; a wrapped view now finds its lines by each one's rows, so it no longer stops 65535 rows down
- 0.1.6: Tables, tabs and filters
    - `ColumnTable`, `Column`, `Width`, `Sort` and `TableRow`, from the tables of zfs-browser, squawk, mping-rs, edge-xdp-flood and ztop: columns that fit or give way by priority, cells cut with an `…`, the sort column marked, rows formatted only in view
    - `TabBar` and `tab_step`, from squawk's host tabs, narrowing to wiremeup's `‹ choice ›`
    - `Filter`, `FilterBar` and `hbar`, first for wp-scanner's browser; `fit_line` and `Cut`, a styled line cut to fit
- 0.1.5: Event loop, layout and test helpers
    - `Waker`, `Input`, `next_event` / `next_key`, `is_ctrl_c` and `DrawErrors`, from edge-xdp-flood's condvar waker, keyboard thread and draw-error streak, collector-status's wake channel and wiremeup's `next_key`
    - `Split` from zfs-browser's list / detail split, `Breadcrumb` from nft-browser's and zfs-browser's header line, `centered_rect` from squawk, nft-browser and zfs-browser
    - `render_buffer`, `buffer_rows` and `buffer_text`, from the `TestBackend` text readers in nft-browser and zfs-browser
- 0.1.4: Log pane, status bar and charts
    - `LogBuffer`, `LogView` and `LogScroll`, merged from edge-xdp-flood's EVENTS pane and mping-rs's log popup; `LogSink` (feature `log`) from edge-xdp-flood's `log` backend
    - `StatusBar`, `KeyHints`, `Toast`, `Prompt` and `pill`, from the footers and status lines of all the apps; the y/N prompt from edge-xdp-flood's confirm bar and squawk's prompt
    - `TimeChart`, `Trace`, `braille_spark` and `nice_ceil`, from the braille charts in edge-xdp-flood, mping-rs, squawk, zfs-browser and collector-status
- 0.1.3: Forms, lists and scrolling views
    - `ListCursor`, merged from the list and table selection in zfs-browser, mping-rs, squawk, nft-browser and wiremeup
    - `Form` with text, checkbox and choice `Field`s, from wiremeup's form, mping-rs's add-target dialog and edge-xdp-flood's config dialog
    - `LineEditor` covers what those had from tui-input: grapheme-wise editing, the kill buffer (Ctrl-Y), the Alt word keys; plus `idle_line`, `take` and `clear`
    - `Scroll`, `TextView` and `CanvasView`, from the detail panes of squawk, zfs-browser and nft-browser, squawk's off-screen host view, wiremeup's preview and mping-rs's log popup; `HelpPopup` scrolls through a `Scroll`; `range_label`
- 0.1.2: Popups and prompts
    - `HelpPopup`, from the help overlays in zfs-browser, nft-browser, squawk, collector-status and edge-xdp-flood
    - `LineEditor`, `InputDialog`, `ConfirmDialog` and `confirm_answer`, from zfs-browser's and nft-browser's modals
    - `wrap_lines`, `ellipsize_start` and `ellipsize_end`, measuring in display columns
- 0.1.1: Signal handling
    - `SignalHandler` for termination signals, from mping-rs's signal-hook listener and edge-xdp-flood's SIGHUP handling
- 0.1.0: Initial library version
    - `TerminalGuard`, merged from the per-app copies in mping-rs, edge-xdp-flood, squawk, zfs-browser, nft-browser and collector-status

This library collects the TUI plumbing that had been copied (and had drifted) between several of my applications, so that a fix lands in all of them at once.
