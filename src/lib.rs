// Copyright (c) 2026 Mikko Tanner. All rights reserved.

/*!
Small shared building blocks for ratatui + crossterm TUIs: the parts every
app needs but none of them is about. Not a framework — there is no app trait
and no run loop; each app keeps its own event loop and draws its own views.

- [`TerminalGuard`]: raw mode + alternate screen (+ optional kitty keyboard
  protocol) for the guard's lifetime, restored on drop, on a failed setup
  and from a panic hook ([`PanicPolicy`] picks which threads' panics may
  tear the terminal down; the others are held, see [`held_panics`]).
- [`tui_active`], [`eprintln_safe()`] / [`eprintln_safe!`]: keep stray stderr
  output (and log echoes) off the TUI while it is up.
- [`GuardBuilder::capture_stderr`]: or let it all be written: stderr itself
  goes into a [`LogBuffer`] while the guard is alive, whoever writes to it,
  and is the shell's again before a panic report or a last word is printed;
  [`LogLevel::of_line`] reads a line's level off its first word.
- [`SignalHandler`]: SIGINT / SIGTERM / SIGHUP / SIGQUIT go to the app's
  quit path; a repeat (or no quit path at all) restores the terminal and
  terminates, so a `kill` never leaves the shell in raw mode.
- [`HelpPopup`]: a help overlay sized to its text (or a key / description
  table), centered, capped to the screen, scrollable.
- [`wrap_lines`], [`ellipsize_start`], [`ellipsize_end`], [`range_label`]:
  measuring and fitting text in display columns.
- [`Visible`]: text from outside shown as it is: tabs to their stops, and
  control characters, bidirectional overrides and invisible characters as
  glyphs, where ratatui would drop them without a trace; styled by byte
  ranges, as a lexer gives them.
- [`Lang`], [`Syntax`], [`Token`]: such a lexer: PHP (and the HTML around
  it), CSS, JavaScript and Perl read into byte ranges with what they are,
  and the colour of each kind; for the reader's eye, never failing.
- [`FileRead`], [`FileContent`], [`FileText`], [`NotRegular`]: a file an
  app has opened, read for such a view: a regular file only, at most a cap
  of it, a binary one named and not shown, the text as UTF-8 where it is.
- [`LineEditor`]: a single-line text editor with readline keys, scrolling
  by display width, optional masking.
- [`InputDialog`], [`ConfirmDialog`], [`confirm_answer`]: modal prompts
  around the app's own state.
- [`ListCursor`]: selection and scroll offset of a list or table, kept
  across frames; keys, paging by the last draw, the visible window.
- [`Form`]: a modal form of text, checkbox and choice [`Field`]s, with
  focus, optional buttons, a note and the validation error.
- [`Scroll`], [`TextView`], [`CanvasView`]: a view taller than its area,
  scrolled by line with the last page kept full: text, or a whole layout
  drawn on an off-screen buffer. Text can also scroll sideways and number
  its lines.
- [`TextSearch`]: a search in such a text, as `less` has it: typed as a
  [`Filter`], every match marked and the current one apart, `n` / `N`
  stepping through them and bringing each into view.
- [`LogBuffer`], [`LogView`], [`LogScroll`]: a log pane: a bounded ring of
  messages any thread pushes to (echoed to the shell while the TUI isn't
  up), its tail following new lines; `LogSink` feeds it from the `log`
  crate (feature `log`). The times in UTC or at an offset, in a layout of
  the app's if it has one ([`Stamp`], [`timesince`]'s `DateFormat`).
- [`StatusBar`], [`KeyHints`], [`Toast`], [`Prompt`]: the bottom line: a
  status either side, the key legend fitted between them hint by hint, a
  one-shot message, and an inline y/N question that lapses unanswered.
- [`TimeChart`], [`Trace`], [`braille_spark`]: time series as braille
  lines up to now, gaps kept, scaled to what is in view, the latest values
  in the border; and a sparkline in a string.
- [`Waker`], [`Input`], [`next_event`], [`next_key`], [`is_ctrl_c`],
  [`DrawErrors`]: event-loop pieces: a redraw asked for from any thread,
  the terminal read on its own thread so one wait covers keys and wakes,
  key releases skipped, and failed frames counted rather than fatal.
- [`ColumnTable`], [`Column`], [`Sort`], [`TableRow`]: a table whose
  columns fit the width, the least important left out when narrow, cells
  cut with an `…`, the sort column marked; [`TabBar`]: a row of tabs that
  becomes `‹ tab ›` when narrow; [`fit_line`]: a styled line cut to fit.
- [`GridTable`], [`GridState`]: a table that states its own width
  instead: columns as wide as their content has ever been and never
  narrower again, the layout around it taking the rest; a row and a column
  selected, a scrollbar over its border, the rows formatted beforehand.
- [`Filter`], [`FilterBar`]: a list's filter typed as you go, Enter to
  keep it and Esc to drop it, the list's keys passed through; [`hbar`]:
  a horizontal bar in eighth blocks.
- [`FilterTerm`], [`Cmp`], [`contains_folded`]: what such a filter's text
  asks, word by word: `p:akismet<5.0` read into a scope, a text and a
  bound, which the app gives their meaning; and a word found in any case.
- [`Gauge`], [`Levels`]: a share of a whole on one line: a label, the bar,
  the percentage and a text, coloured by a warning level and a bad one.
- [`centered_rect`], [`Split`], [`Breadcrumb`]: a popup's place, two panes
  whose share Ctrl-←/→ moves, a header of the app's name and where the
  user is.
- [`copy_to_clipboard`], [`osc52`]: a text onto the clipboard of the
  machine the terminal runs on, by OSC 52: through SSH, with no clipboard
  tool where the app runs.
- [`render_buffer`], [`render_stateful_buffer`], [`buffer_rows`],
  [`buffer_text`]: a rendered buffer read back as text, for tests.

Dates, times of day and durations are written by [`timesince`], which is
re-exported: its `DateFormat`, `UtcOffset` and `DurationFormat` are there
for the app's own without another dependency.
*/

mod breadcrumb;
mod capture;
mod chart;
mod clipboard;
mod dialog;
mod editor;
mod events;
mod file;
mod filter;
mod form;
mod gauge;
mod grid;
mod layout;
mod list;
mod logview;
mod popup;
mod scroll;
mod search;
mod signals;
mod statusbar;
mod syntax;
mod table;
mod tabs;
mod term;
mod terminal;
mod testing;
mod text;
mod visible;

pub use breadcrumb::Breadcrumb;
pub use chart::{TimeChart, Trace, braille_spark, hbar, nice_ceil};
pub use clipboard::{OSC52_MAX_BYTES, copy_to_clipboard, osc52};
pub use dialog::{Answer, ConfirmDialog, InputDialog, confirm_answer};
pub use editor::{EditOutcome, EditorStyle, LineEditor};
pub use events::{
    DrawErrors, DrawReport, Input, Waker, is_ctrl_c, next_event, next_key,
};
pub use file::{FileContent, FileRead, FileText, NotRegular};
pub use filter::{Filter, FilterBar, FilterOutcome};
pub use form::{Field, Focus, Form, FormAction};
pub use gauge::{Gauge, Levels};
pub use grid::{GridState, GridTable};
pub use layout::{Split, centered_rect};
pub use list::{ListCursor, Nav, NavOutcome};
#[cfg(feature = "log")]
pub use logview::LogSink;
pub use logview::{Echo, LogBuffer, LogEntry, LogLevel, LogScroll, LogView, Stamp};
pub use popup::HelpPopup;
pub use scroll::{CanvasView, Scroll, TextLayout, TextView};
pub use search::{TextSearch, ViewWrap};
pub use signals::{Signal, SignalBuilder, SignalHandler};
pub use statusbar::{KeyHints, PROMPT_TTL, Prompt, Reply, StatusBar, Toast, pill};
pub use syntax::{Lang, Syntax, Token};
pub use table::{Column, ColumnTable, Sort, TableRow, Width};
pub use tabs::{TabBar, tab_step};
pub use term::{Cmp, FilterTerm, contains_folded};
pub use terminal::{
    GuardBuilder, HeldPanic, PanicPolicy, TerminalGuard, Tui, eprintln_safe, held_panics,
    restore_terminal, take_held_panics, tui_active,
};
pub use testing::{buffer_rows, buffer_text, render_buffer, render_stateful_buffer};
pub use text::{Cut, ellipsize_end, ellipsize_start, fit_line, range_label, wrap_lines};
/// The crate minitui writes dates, times and durations with, for an app's own.
pub use timesince;
pub use visible::Visible;

/**
`eprintln!` that stays silent while a [`TerminalGuard`] owns the terminal
(see [`tui_active`]), so a stray diagnostic can't scribble over the TUI.
It only gates *your* prints: other crates' output and panics are not
covered (the guard's panic hook handles the latter, and
[`GuardBuilder::capture_stderr`] the former).
*/
#[macro_export]
macro_rules! eprintln_safe {
    ($($arg:tt)*) => {
        $crate::eprintln_safe(::std::format_args!($($arg)*))
    };
}
