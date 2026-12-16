// Copyright (c) 2026 Mikko Tanner. All rights reserved.

/*!
A log pane: [`LogBuffer`], a bounded ring of recent messages that any thread
can push to, and [`LogView`], which shows its newest lines and follows new
ones. Merged from edge-xdp-flood's EVENTS pane and mping-rs's log popup:
- both kept the last N messages behind a lock, each with its level and
  time, and styled a message by its level;
- both echoed a message to the shell while the TUI wasn't up, so what
  happened during setup stays visible; flood echoed on stdout, the stream
  the TUI writes to itself (see [`Echo::Stdout`]);
- flood fed its ring from the `log` crate ([`LogSink`], behind the `log`
  feature here);
- mping counted every message ever pushed (for its line cache). Here the
  count keeps a scrolled-up view on the lines it shows while new ones
  arrive and old ones drop out; flood's view, counted back from the
  newest, slid under the reader with every new line.
*/

use std::collections::VecDeque;
use std::fmt;
use std::io::{Write, stderr, stdout};
use std::ops::Range;
#[cfg(feature = "log")]
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyEvent, KeyModifiers};
#[cfg(feature = "log")]
use log::{LevelFilter, Log, Metadata, Record, SetLoggerError};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, StatefulWidget, Widget};
use timesince::{CivilTime, DateFormat, UtcOffset};

use crate::scroll::Chrome;
use crate::terminal::lock;
use crate::{NavOutcome, Scroll, tui_active};

/* ===== consts, statics and macros ========================================= */

/// How std's panic report goes on after `thread 'name' `.
static PANICKED_AT: &str = "panicked at";
/// What ends a line or a column in a message; see [`one_row`].
const ROW_BREAKS: [char; 3] = ['\n', '\r', '\t'];

/**
`LogBuffer::error(msg)` and friends: `msg` at that level, through the
method named first (`push` there, `show` on a [`Toast`](crate::Toast)).
*/
macro_rules! level_fns {
    (&self $method:ident; $($name:ident => $level:ident),+ $(,)?) => {
        $(
            #[doc = concat!(
                "[`Self::", stringify!($method), "`] `msg` at ",
                "[`LogLevel::", stringify!($level), "`]."
            )]
            pub fn $name(&self, msg: impl Into<String>) {
                self.$method(LogLevel::$level, msg);
            }
        )+
    };
    (&mut self $method:ident; $($name:ident => $level:ident),+ $(,)?) => {
        $(
            #[doc = concat!(
                "[`Self::", stringify!($method), "`] `msg` at ",
                "[`LogLevel::", stringify!($level), "`]."
            )]
            pub fn $name(&mut self, msg: impl Into<String>) {
                self.$method(LogLevel::$level, msg);
            }
        )+
    };
}
pub(crate) use level_fns;

/* ===== types ============================================================== */

/**
How much a message matters, most severe first (so `level <= LogLevel::Warn`
is "a warning or worse"). The syslog levels apps use, plus trace; the `log`
crate's five map onto them.
*/
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogLevel {
    Critical,
    Error,
    Warn,
    Notice,
    #[default]
    Info,
    Debug,
    Trace,
}

/// One message in a [`LogBuffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub when: SystemTime,
    pub level: LogLevel,
    pub msg: String,
}

/// Where a [`LogBuffer`] echoes a message while the TUI isn't up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Echo {
    #[default]
    Off,
    /**
    On stdout, flushed line by line: the stream the TUI draws on, so an
    echo can't land on the alternate screen. On stderr it can, where the
    two streams don't reach the terminal in program order: piped through
    separate buffers, or as separate channels over SSH (flood's finding).
    */
    Stdout,
    /// On stderr: for an app whose stdout is redirected, or whose shell
    /// output is all on stderr.
    Stderr,
}

/**
How a [`LogView`] shows a message's time: in UTC, unless the view is given
an offset ([`LogView::offset`]).
*/
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Stamp {
    None,
    /// `12:34:56`
    Time,
    /// `2026-11-06 12:34:56`: unambiguous over a run of several days.
    #[default]
    DateTime,
    /// A layout of the app's own: `DateFormat::TIME.fraction(3)` for
    /// `12:34:56.789`, `DateFormat::RFC3339` for a time with its offset.
    Layout(DateFormat),
}

/**
The last `capacity` messages, oldest first, for a [`LogView`]: shared
between threads (behind an `Arc`, or a `static` built in a `LazyLock`),
pushed to from anywhere. Optionally echoes each message to the shell while
the TUI isn't up, see [`LogBuffer::echo`].

```
use minitui::{Echo, LogBuffer, LogLevel};

let log = LogBuffer::new(1000).echo(Echo::Stdout, LogLevel::Notice);
log.info("listening on :8080");
log.push(LogLevel::Warn, format!("{} retries", 3));
assert_eq!(log.len(), 2);
```
*/
#[derive(Debug)]
pub struct LogBuffer {
    ring: Mutex<Ring>,
    echo: Echo,
    /// Echo messages at this level or more severe.
    echo_level: LogLevel,
}

#[derive(Debug)]
struct Ring {
    entries: VecDeque<LogEntry>,
    capacity: usize,
    /// Messages ever pushed (and not cleared): the sequence number of the next.
    total: u64,
}

/**
A [`LogView`]'s scroll position: following the newest line until moved up,
then staying on the lines it shows while new ones arrive (and older ones
drop out of the buffer). End, or ↓ back to the bottom, follows again.
*/
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogScroll {
    scroll: Scroll,
    follow: bool,
    /// The sequence number of the buffer's oldest message on the last draw.
    first: u64,
}

/**
The tail of a [`LogBuffer`], rendered through a [`LogScroll`] (as a
`StatefulWidget`): one line per message (`time LEVEL: message`, styled by
level), cut at the right edge. Only the lines in view are formatted. While
scrolled up, the bottom border says which lines are in view.

```no_run
# use ratatui::Frame;
# use ratatui::widgets::Block;
# use crossterm::event::KeyEvent;
use minitui::{LogBuffer, LogScroll, LogView, Stamp};

# fn demo(frame: &mut Frame, key: KeyEvent, log: &LogBuffer, scroll: &mut LogScroll) {
scroll.key(key); // ↑ ↓ PgUp PgDn Home End; End follows again
let view = LogView::new(log).stamp(Stamp::Time).block(Block::bordered().title(" log "));
frame.render_stateful_widget(view, frame.area(), scroll);
# }
```
*/
#[must_use]
pub struct LogView<'a> {
    log: &'a LogBuffer,
    stamp: Stamp,
    offset: UtcOffset,
    levels: bool,
    format: Option<&'a dyn Fn(&LogEntry) -> Line<'static>>,
    chrome: Chrome<'a>,
}

/**
A `log::Log` backend feeding a [`LogBuffer`] (the `log` feature): records at
`level` or more severe, their text only (no target).

```no_run
# #[cfg(feature = "log")] {
use std::sync::Arc;
use log::LevelFilter;
use minitui::{Echo, LogBuffer, LogLevel, LogSink};

let events = Arc::new(LogBuffer::new(2000).echo(Echo::Stdout, LogLevel::Info));
LogSink::new(events.clone(), LevelFilter::Info).install().expect("the only logger");
log::warn!("policy map 90% full");
# }
```
*/
#[cfg(feature = "log")]
#[derive(Debug)]
pub struct LogSink {
    buffer: Arc<LogBuffer>,
    level: LevelFilter,
}

/* ===== LogLevel =========================================================== */

impl LogLevel {
    /// `CRIT`, `ERROR`, `WARN`, `NOTE`, `INFO`, `DEBUG`, `TRACE`.
    pub fn tag(self) -> &'static str {
        match self {
            Self::Critical => "CRIT",
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Notice => "NOTE",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }

    /**
    The level a line of someone else's output gives itself, by the word it
    starts with, in any case and after any `[`: `error:`, `ERROR`, `fatal`,
    `panic` (and std's `thread '…' panicked at`) are [`LogLevel::Error`],
    `critical` is [`LogLevel::Critical`], `warning:` / `[WARN]` are
    [`LogLevel::Warn`], `note` / `notice`, `debug` and `trace` their own,
    anything else [`LogLevel::Info`]. What a captured stderr is sorted by
    unless the app knows its own lines better.

    ```
    use minitui::LogLevel;

    assert_eq!(LogLevel::of_line("error[E0308]: mismatched types"), LogLevel::Error);
    assert_eq!(LogLevel::of_line("[WARN] disk 91% full"), LogLevel::Warn);
    assert_eq!(LogLevel::of_line("Errors: 0"), LogLevel::Info);
    ```
    */
    pub fn of_line(line: &str) -> Self {
        let rest = line.trim_start().trim_start_matches('[');
        let word = &rest[..rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len())];
        let is = |names: &[&str]| names.iter().any(|name| word.eq_ignore_ascii_case(name));
        if is(&["critical", "crit"]) {
            Self::Critical
        } else if is(&["error", "err", "fatal", "panic"]) || (word == "thread" && rest.contains(PANICKED_AT)) {
            Self::Error
        } else if is(&["warning", "warn"]) {
            Self::Warn
        } else if is(&["notice", "note"]) {
            Self::Notice
        } else if is(&["debug"]) {
            Self::Debug
        } else if is(&["trace"]) {
            Self::Trace
        } else {
            Self::Info
        }
    }

    /// The style of a message at this level: red for errors, yellow for
    /// warnings, cyan for notices, plain for info, dim below.
    pub fn style(self) -> Style {
        match self {
            Self::Critical => Style::new().bold().on_light_red(),
            Self::Error => Style::new().bold().light_red(),
            Self::Warn => Style::new().light_yellow(),
            Self::Notice => Style::new().cyan(),
            Self::Info => Style::new(),
            Self::Debug => Style::new().dim(),
            Self::Trace => Style::new().dim().italic(),
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

#[cfg(feature = "log")]
impl From<log::Level> for LogLevel {
    fn from(level: log::Level) -> Self {
        match level {
            log::Level::Error => Self::Error,
            log::Level::Warn => Self::Warn,
            log::Level::Info => Self::Info,
            log::Level::Debug => Self::Debug,
            log::Level::Trace => Self::Trace,
        }
    }
}

/* ===== LogEntry =========================================================== */

impl LogEntry {
    /// A message from now.
    pub fn new(level: LogLevel, msg: impl Into<String>) -> Self {
        Self {
            when: SystemTime::now(),
            level,
            msg: msg.into(),
        }
    }

    /// `time LEVEL: message`: the time dim, the message in its level's style;
    /// without the `LEVEL: ` unless `levels`.
    pub fn line(&self, stamp: Stamp, levels: bool) -> Line<'static> {
        self.line_at(stamp, levels, UtcOffset::UTC)
    }

    /// [`line`](Self::line) with the time as a clock at `offset` reads it.
    pub fn line_at(&self, stamp: Stamp, levels: bool, offset: UtcOffset) -> Line<'static> {
        let mut spans = Vec::with_capacity(3);
        if let Some(time) = stamp.format_at(self.when, offset) {
            spans.push(Span::styled(format!("{time} "), Style::new().dim()));
        }
        if levels {
            spans.push(Span::raw(format!("{}: ", self.level)));
        }
        spans.push(Span::styled(one_row(&self.msg), self.level.style()));
        Line::from(spans)
    }
}

/// `2026-11-06 12:34:56 WARN: message`, as echoed.
impl fmt::Display for LogEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let time = Stamp::DateTime.format(self.when).unwrap_or_default();
        write!(f, "{time} {}: {}", self.level, self.msg)
    }
}

/**
`msg` for the one row a message has in the pane: a line break or a tab
shows as a space. The terminal draws no control character, so the lines of
an error with its causes ran together without one, and columns apart by a
tab likewise. Any other control character is left for the drawing to drop.
*/
fn one_row(msg: &str) -> String {
    match msg.contains(ROW_BREAKS) {
        true => msg.replace("\r\n", " ").replace(ROW_BREAKS, " "),
        false => msg.to_string(),
    }
}

/**
`when` as a clock at `offset` reads it, in one step from its seconds: by
way of the UTC reading the calendar is worked out three times, for every
line of the log on every frame. A time before the epoch, which no log line
has, goes that way.
*/
fn civil_at(when: SystemTime, offset: UtcOffset) -> CivilTime {
    match when.duration_since(UNIX_EPOCH).map(|since| (i64::try_from(since.as_secs()), since.subsec_nanos())) {
        Ok((Ok(secs), nanos)) => CivilTime::at(secs, offset).with_nanos(nanos),
        _ => CivilTime::from(when).to_offset(offset),
    }
}

/* ===== Stamp ============================================================== */

impl Stamp {
    /// `when` in this form, in UTC; `None` for [`Stamp::None`].
    pub fn format(self, when: SystemTime) -> Option<String> {
        self.format_at(when, UtcOffset::UTC)
    }

    /// `when` in this form, as a clock at `offset` reads it; `None` for [`Stamp::None`].
    pub fn format_at(self, when: SystemTime, offset: UtcOffset) -> Option<String> {
        let layout = match self {
            Self::None => return None,
            Self::Time => DateFormat::TIME,
            Self::DateTime => DateFormat::DATE_TIME,
            Self::Layout(layout) => layout,
        };
        Some(layout.format(civil_at(when, offset)))
    }
}

/* ===== LogBuffer ========================================================== */

impl LogBuffer {
    /// Room for the last `capacity` messages (at least one).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            ring: Mutex::new(Ring {
                entries: VecDeque::with_capacity(capacity),
                capacity,
                total: 0,
            }),
            echo: Echo::Off,
            echo_level: LogLevel::Info,
        }
    }

    /**
    Also write each message at `level` or more severe to the shell, as
    `2026-11-06 12:34:56 WARN: message`, while the TUI isn't up: during
    setup, and after the guard has restored the terminal.
    */
    pub fn echo(mut self, to: Echo, level: LogLevel) -> Self {
        (self.echo, self.echo_level) = (to, level);
        self
    }

    /// Add a message; the oldest drops out when the buffer is full.
    pub fn push(&self, level: LogLevel, msg: impl Into<String>) {
        let entry = LogEntry::new(level, msg);
        // outside the lock: a blocked stream mustn't stall the other threads
        if level <= self.echo_level && !tui_active() {
            self.echo_entry(&entry);
        }
        self.keep(entry);
    }

    /// Add a message without the echo: a line off a captured stderr, which an
    /// echo there would send straight back in.
    pub(crate) fn push_quiet(&self, level: LogLevel, msg: impl Into<String>) {
        self.keep(LogEntry::new(level, msg));
    }

    fn keep(&self, entry: LogEntry) {
        let mut ring = lock(&self.ring);
        if ring.entries.len() == ring.capacity {
            ring.entries.pop_front();
        }
        ring.entries.push_back(entry);
        ring.total += 1;
    }

    level_fns!(&self push;
        critical => Critical,
        error => Error,
        warn => Warn,
        notice => Notice,
        info => Info,
        debug => Debug,
        trace => Trace,
    );

    /// Messages held now.
    pub fn len(&self) -> usize {
        lock(&self.ring).entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn capacity(&self) -> usize {
        lock(&self.ring).capacity
    }

    /// Messages ever pushed, those dropped out included: changes when one arrives.
    pub fn total(&self) -> u64 {
        lock(&self.ring).total
    }

    /// Drop every message.
    pub fn clear(&self) {
        lock(&self.ring).entries.clear();
    }

    /// Read the messages, oldest first, under the lock: keep `f` short.
    pub fn with<R>(&self, f: impl FnOnce(&VecDeque<LogEntry>) -> R) -> R {
        f(&lock(&self.ring).entries)
    }

    fn echo_entry(&self, entry: &LogEntry) {
        // a write and a flush per line: the TUI may claim the terminal next
        let _ = match self.echo {
            Echo::Off => Ok(()),
            Echo::Stdout => {
                let mut out = stdout().lock();
                writeln!(out, "{entry}").and_then(|()| out.flush())
            }
            Echo::Stderr => writeln!(stderr().lock(), "{entry}"),
        };
    }
}

/* ===== LogScroll ========================================================== */

impl Default for LogScroll {
    fn default() -> Self {
        Self {
            scroll: Scroll::new(),
            follow: true,
            first: 0,
        }
    }
}

impl LogScroll {
    /// Following the newest line.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the view follows the newest line (else it stays where it was moved).
    pub fn following(&self) -> bool {
        self.follow
    }

    /// Back to the newest line, following it.
    pub fn follow(&mut self) {
        self.follow = true;
    }

    /**
    One key: ↑ ↓ Home End PgUp PgDn, without modifiers, as
    [`Scroll::key`]. A move up stops following; one that reaches the
    bottom (End, or ↓ / PgDn onto it) follows again.
    */
    pub fn key(&mut self, key: KeyEvent) -> NavOutcome {
        self.key_with(key, KeyModifiers::NONE)
    }

    /// As [`LogScroll::key`], with exactly `modifiers` held (see [`Scroll::key_with`]).
    pub fn key_with(&mut self, key: KeyEvent, modifiers: KeyModifiers) -> NavOutcome {
        let outcome = self.scroll.key_with(key, modifiers);
        if outcome != NavOutcome::Ignored {
            self.follow = self.scroll.at_bottom();
        }
        outcome
    }

    /**
    The messages of a buffer holding `len` from sequence number `first`
    on, to show in `rows`: the newest when following, else the same ones
    as last time, as far as they are still held.
    */
    fn window(&mut self, first: u64, len: usize, rows: usize) -> Range<usize> {
        let offset = match self.follow {
            true => usize::MAX,
            false => {
                let dropped = first.saturating_sub(self.first);
                let dropped = usize::try_from(dropped).unwrap_or(usize::MAX);
                self.scroll.offset().saturating_sub(dropped)
            }
        };
        self.scroll.set_offset(offset);
        self.first = first;
        self.scroll.window(len, rows)
    }
}

/* ===== LogView ============================================================ */

impl<'a> LogView<'a> {
    pub fn new(log: &'a LogBuffer) -> Self {
        Self {
            log,
            stamp: Stamp::default(),
            offset: UtcOffset::UTC,
            levels: true,
            format: None,
            chrome: Chrome::default(),
        }
    }

    /// How the time shows ([`Stamp::DateTime`] by default).
    pub fn stamp(mut self, stamp: Stamp) -> Self {
        self.stamp = stamp;
        self
    }

    /**
    The clock the times are read from: UTC by default, `UtcOffset::east(2, 0)`
    for one two hours east of it. With the `local` feature
    `UtcOffset::local()` is the system's time zone as it is now; an offset
    is fixed, so an app that runs over a change of daylight saving asks
    again when it draws.
    */
    pub fn offset(mut self, offset: UtcOffset) -> Self {
        self.offset = offset;
        self
    }

    /// Whether the `LEVEL: ` tag shows (it does by default; the color tells
    /// the level either way).
    pub fn levels(mut self, levels: bool) -> Self {
        self.levels = levels;
        self
    }

    /// Format each message with `format` instead of [`LogEntry::line`].
    pub fn format(mut self, format: &'a dyn Fn(&LogEntry) -> Line<'static>) -> Self {
        self.format = Some(format);
        self
    }

    /// The block around the log; the position indicator goes in its bottom border.
    pub fn block(mut self, block: Block<'a>) -> Self {
        self.chrome.block = Some(block);
        self
    }

    /// What the position indicator counts (`lines`, the default); `None` for no
    /// indicator. It shows only while scrolled up from the newest.
    pub fn indicator(mut self, what: impl Into<Option<&'a str>>) -> Self {
        self.chrome.what = what.into();
        self
    }

    /// The indicator's style (dim by default).
    pub fn indicator_style(mut self, style: impl Into<Style>) -> Self {
        self.chrome.style = style.into();
        self
    }
}

impl StatefulWidget for LogView<'_> {
    type State = LogScroll;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut LogScroll) {
        let Self {
            log,
            stamp,
            offset,
            levels,
            format,
            mut chrome,
        } = self;
        let inner = chrome.inner(area);
        let lines: Vec<Line> = {
            let ring = lock(&log.ring);
            let len = ring.entries.len();
            let first = ring.total.saturating_sub(len as u64);
            let shown = state.window(first, len, inner.height.into());
            ring.entries
                .range(shown)
                .map(|e| format.map_or_else(|| e.line_at(stamp, levels, offset), |f| f(e)))
                .collect()
        };
        if state.follow {
            chrome.what = None;
        }
        chrome.render(area, buf, &state.scroll);
        Paragraph::new(lines).render(inner, buf);
    }
}

/* ===== LogSink ============================================================ */

#[cfg(feature = "log")]
impl LogSink {
    pub fn new(buffer: Arc<LogBuffer>, level: LevelFilter) -> Self {
        Self { buffer, level }
    }

    /// Make this the process's `log` backend, at its level.
    pub fn install(self) -> Result<(), SetLoggerError> {
        let level = self.level;
        log::set_boxed_logger(Box::new(self))?;
        log::set_max_level(level);
        Ok(())
    }
}

#[cfg(feature = "log")]
impl Log for LogSink {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= self.level
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            self.buffer
                .push(record.level().into(), record.args().to_string());
        }
    }

    // each echo is flushed as written; the buffer itself is memory
    fn flush(&self) {}
}

/* ===== tests ============================================================== */

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyCode;
    use std::time::Duration;

    use crate::{buffer_rows, render_buffer};

    fn numbered(capacity: usize, n: usize) -> LogBuffer {
        let log = LogBuffer::new(capacity);
        for i in 0..n {
            log.info(format!("m{i}"));
        }
        log
    }

    /// The messages shown in a borderless pane `rows` tall, without time or level.
    fn shown(log: &LogBuffer, scroll: &mut LogScroll, rows: u16) -> Vec<String> {
        let mut buf = Buffer::empty(Rect::new(0, 0, 8, rows));
        LogView::new(log)
            .stamp(Stamp::None)
            .levels(false)
            .render(buf.area, &mut buf, scroll);
        buffer_rows(&buf)
            .into_iter()
            .map(|row| row.trim_end().to_string())
            .collect()
    }

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn the_oldest_drops_out() {
        let log = numbered(3, 5);
        assert_eq!(log.len(), 3);
        assert_eq!(log.total(), 5);
        let msgs = log.with(|e| e.iter().map(|e| e.msg.clone()).collect::<Vec<_>>());
        assert_eq!(msgs, ["m2", "m3", "m4"]);
        log.clear();
        assert!(log.is_empty());
        assert_eq!(LogBuffer::new(0).capacity(), 1);
    }

    #[test]
    fn levels_order_by_severity() {
        assert!(LogLevel::Critical < LogLevel::Error);
        assert!(LogLevel::Warn <= LogLevel::Warn);
        assert!(LogLevel::Debug > LogLevel::Info);
        assert_eq!(LogLevel::Notice.to_string(), "NOTE");
    }

    #[test]
    fn a_line_s_own_level() {
        for (line, level) in [
            ("error: no such file", LogLevel::Error),
            ("ERROR: no such file", LogLevel::Error),
            ("  Fatal - giving up", LogLevel::Error),
            ("error[E0308]: mismatched types", LogLevel::Error),
            ("thread 'worker' panicked at src/a.rs:1:2:", LogLevel::Error),
            ("thread pool of 8", LogLevel::Info),
            ("CRITICAL: out of space", LogLevel::Critical),
            ("warning: unused variable", LogLevel::Warn),
            ("[WARN] 91% full", LogLevel::Warn),
            ("note: see above", LogLevel::Notice),
            ("DEBUG probe 3", LogLevel::Debug),
            ("trace: enter", LogLevel::Trace),
            ("Errors: 0", LogLevel::Info),
            ("warned you", LogLevel::Info),
            ("walked 12 files", LogLevel::Info),
            ("", LogLevel::Info),
            ("äö", LogLevel::Info),
        ] {
            assert_eq!(LogLevel::of_line(line), level, "{line:?}");
        }
    }

    #[test]
    fn stamps_in_utc() {
        assert_eq!(
            Stamp::DateTime.format(at(0)).as_deref(),
            Some("1970-01-01 00:00:00")
        );
        // 2000-02-29 (a leap day) 13:14:15
        let leap = 11_016 * 86_400 + 13 * 3_600 + 14 * 60 + 15;
        assert_eq!(
            Stamp::DateTime.format(at(leap)).as_deref(),
            Some("2000-02-29 13:14:15")
        );
        assert_eq!(Stamp::Time.format(at(leap)).as_deref(), Some("13:14:15"));
        assert_eq!(Stamp::None.format(at(leap)), None);
    }

    #[test]
    fn stamps_at_an_offset_and_in_a_layout_of_the_app_s() {
        // 2000-02-29 23:30:15.250 UTC: the next day, half an hour in, two hours east
        let when = at(11_016 * 86_400 + 23 * 3_600 + 30 * 60 + 15) + Duration::from_millis(250);
        let east = UtcOffset::east(2, 0);
        assert_eq!(
            Stamp::DateTime.format_at(when, east).as_deref(),
            Some("2000-03-01 01:30:15")
        );
        assert_eq!(Stamp::Time.format_at(when, UtcOffset::west(3, 30)).as_deref(), Some("20:00:15"));
        assert_eq!(
            Stamp::Layout(DateFormat::TIME.fraction(3)).format(when).as_deref(),
            Some("23:30:15.250")
        );
        assert_eq!(
            Stamp::Layout(DateFormat::RFC3339).format_at(when, east).as_deref(),
            Some("2000-03-01T01:30:15+02:00")
        );
        assert_eq!(Stamp::None.format_at(when, east), None);

        let entry = LogEntry {
            when,
            level: LogLevel::Info,
            msg: "up".into(),
        };
        assert_eq!(entry.line_at(Stamp::Time, false, east).to_string(), "01:30:15 up");
        assert_eq!(entry.line(Stamp::Time, false).to_string(), "23:30:15 up");
    }

    #[test]
    fn a_line_has_time_level_and_message() {
        let entry = LogEntry {
            when: at(0),
            level: LogLevel::Warn,
            msg: "full".into(),
        };
        assert_eq!(
            entry.line(Stamp::Time, true).to_string(),
            "00:00:00 WARN: full"
        );
        assert_eq!(entry.line(Stamp::None, false).to_string(), "full");
        let line = entry.line(Stamp::None, false);
        assert_eq!(line.spans[0].style, LogLevel::Warn.style());
        assert_eq!(entry.to_string(), "1970-01-01 00:00:00 WARN: full");
    }

    #[test]
    fn follows_the_newest() {
        let log = numbered(100, 10);
        let mut scroll = LogScroll::new();
        assert_eq!(shown(&log, &mut scroll, 3), ["m7", "m8", "m9"]);
        log.info("m10");
        assert_eq!(shown(&log, &mut scroll, 3), ["m8", "m9", "m10"]);
    }

    #[test]
    fn scrolled_up_it_stays_on_its_lines() {
        let log = numbered(100, 10);
        let mut scroll = LogScroll::new();
        shown(&log, &mut scroll, 3);
        assert_eq!(scroll.key(KeyEvent::from(KeyCode::Up)), NavOutcome::Moved);
        assert!(!scroll.following());
        log.info("m10");
        assert_eq!(shown(&log, &mut scroll, 3), ["m6", "m7", "m8"]);
        // ↓ ↓ ↓ back onto the bottom follows again
        for _ in 0..3 {
            scroll.key(KeyEvent::from(KeyCode::Down));
        }
        assert!(scroll.following());
        log.info("m11");
        assert_eq!(shown(&log, &mut scroll, 3), ["m9", "m10", "m11"]);
    }

    #[test]
    fn scrolled_up_it_stays_while_old_lines_drop_out() {
        let log = numbered(10, 10);
        let mut scroll = LogScroll::new();
        shown(&log, &mut scroll, 3);
        scroll.key(KeyEvent::from(KeyCode::PageUp));
        assert_eq!(shown(&log, &mut scroll, 3), ["m5", "m6", "m7"]);
        for i in 10..13 {
            log.info(format!("m{i}"));
        }
        assert_eq!(shown(&log, &mut scroll, 3), ["m5", "m6", "m7"]);
        // once its lines are gone, it is at the oldest
        for i in 13..20 {
            log.info(format!("m{i}"));
        }
        assert_eq!(shown(&log, &mut scroll, 3), ["m10", "m11", "m12"]);
        scroll.key(KeyEvent::from(KeyCode::End));
        assert!(scroll.following());
    }

    #[test]
    fn the_indicator_only_while_scrolled_up() {
        let log = numbered(100, 20);
        let mut scroll = LogScroll::new();
        let area = Rect::new(0, 0, 30, 5);
        let bottom = |scroll: &mut LogScroll| {
            let mut buf = Buffer::empty(area);
            LogView::new(&log)
                .block(Block::bordered())
                .render(area, &mut buf, scroll);
            buffer_rows(&buf).swap_remove(4)
        };
        assert!(!bottom(&mut scroll).contains("lines"));
        scroll.key(KeyEvent::from(KeyCode::Home));
        assert!(bottom(&mut scroll).contains(" lines 1–3 of 20 "));
    }

    #[cfg(feature = "log")]
    #[test]
    fn the_log_sink_pushes_at_its_level() {
        let buffer = Arc::new(LogBuffer::new(10));
        let sink = LogSink::new(buffer.clone(), LevelFilter::Info);
        sink.log(
            &Record::builder()
                .level(log::Level::Warn)
                .args(format_args!("hot"))
                .build(),
        );
        sink.log(
            &Record::builder()
                .level(log::Level::Debug)
                .args(format_args!("noise"))
                .build(),
        );
        let held = buffer.with(|e| {
            e.iter()
                .map(|e| (e.level, e.msg.clone()))
                .collect::<Vec<_>>()
        });
        assert_eq!(held, [(LogLevel::Warn, "hot".to_string())]);
    }

    #[test]
    fn a_message_of_several_lines_on_its_one_row() {
        let entry = |msg: &str| LogEntry { when: at(0), level: LogLevel::Error, msg: msg.into() };
        let chain = entry("Error: open failed\n\nCaused by:\n    No such file");
        assert_eq!(chain.line(Stamp::None, false).to_string(), "Error: open failed  Caused by:     No such file");
        assert_eq!(entry("col1\tcol2\r\nnext").line(Stamp::None, false).to_string(), "col1 col2 next");
        // as the terminal draws it: the breaks are spaces there, not nothing
        let rows = buffer_rows(&render_buffer(Paragraph::new(chain.line(Stamp::None, false)), 60, 1));
        assert_eq!(rows[0].trim_end(), "Error: open failed  Caused by:     No such file");
        assert_eq!(chain.msg, "Error: open failed\n\nCaused by:\n    No such file", "the message itself is kept");
    }

    #[test]
    fn a_time_at_an_offset_in_one_step_is_the_same_time() {
        let offsets = [UtcOffset::UTC, UtcOffset::east(2, 0), UtcOffset::west(3, 30)];
        let whens = [
            UNIX_EPOCH,
            UNIX_EPOCH + Duration::new(1, 999_999_999),
            UNIX_EPOCH + Duration::new(1_797_000_000, 123_456_789),
            UNIX_EPOCH + Duration::from_secs(86_399),
            UNIX_EPOCH + Duration::from_secs(253_402_300_799),
            UNIX_EPOCH - Duration::new(5, 250_000_000),
        ];
        for when in whens {
            for offset in offsets {
                assert_eq!(civil_at(when, offset), CivilTime::from(when).to_offset(offset), "{when:?} at {offset}");
            }
        }
    }
}
