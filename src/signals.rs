// Copyright (c) 2026 Mikko Tanner. All rights reserved.

/*!
Termination signals for a TUI process; see [`SignalHandler`]. The
listener is miniappkit's, shared with programs that have no terminal to
give back; what is added here is that the terminal is restored before
the listener ends the process.
*/

use std::io::Result;

pub use miniappkit::signals::{Signal, SignalBuilder};
use miniappkit::signals::SignalHandler as Listener;

use crate::restore_terminal;

/**
The process-wide termination-signal listener: a thread (signal-hook's
iterator, so the callback is ordinary code, not a signal handler) for
SIGINT, SIGTERM, SIGHUP and SIGQUIT:

- with an `on_signal` callback, the first signal calls it: the app's quit
  path, which drops the [`TerminalGuard`](crate::TerminalGuard) and does
  its own cleanup on the way out;
- a second signal while that is still under way (a hung shutdown) restores
  the terminal and terminates the process through the signal's default
  action, unless [`SignalBuilder::force_on_repeat`] is off;
- without a callback, the first signal already does that: the terminal is
  restored before the process dies, instead of being left in raw mode with
  the alternate screen up as an unhandled `kill` would leave it.

Raw mode turns off the terminal's own signal keys: Ctrl-C and Ctrl-\ arrive
as key events, not SIGINT/SIGQUIT, so the app's key map must handle them.
The signals here come from outside: `kill`, systemd, or a hang-up (SIGHUP)
when an SSH session drops.

The handler lives for the rest of the process: signal-hook can't give a
signal back to its default disposition once registered (dropping the
registration would leave SIGTERM ignored), so the listener is never stopped.

Install it once, early in `main`, before the [`TerminalGuard`](crate::TerminalGuard).

```no_run
use std::sync::atomic::{AtomicBool, Ordering};
use minitui::SignalHandler;

static QUIT: AtomicBool = AtomicBool::new(false);

SignalHandler::builder()
    .on_signal(|_| QUIT.store(true, Ordering::Release))
    .install()?;
# Ok::<(), std::io::Error>(())
```
*/
pub struct SignalHandler;

impl SignalHandler {
    /// No callback: any of the four signals restores the terminal and terminates.
    pub fn install() -> Result<()> {
        Self::builder().install()
    }

    /**
    Defaults: all four signals, no callback, force on a repeated signal,
    and the terminal restored before the listener ends the process. That
    last one is the builder's `before_exit` hook: an app that sets its
    own replaces it, and must call
    [`restore_terminal`](crate::restore_terminal()) in it.
    */
    pub fn builder() -> SignalBuilder {
        Listener::builder().before_exit(restore_terminal)
    }
}
