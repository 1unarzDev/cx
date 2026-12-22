//! What shows between Enter and the first frame: the alternate screen with cx's name on
//! it, before cx asks the terminal anything or reads a file. Both can take seconds (a
//! terminal that answers late, a disk under load), and the shell's screen standing there
//! unchanged read as a stall (the user, 12-21).
use std::{
    io::Write,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Still not drawn by then: say so.
const SLOW: Duration = Duration::from_millis(150);

pub(super) struct Opening {
    /// Over: nothing more is written (the first frame, or the shell, has the screen).
    over: Arc<Mutex<bool>>,
}
impl Opening {
    /// None where there is no terminal to show it on.
    pub(super) fn show() -> Option<Self> {
        let tty = unsafe { libc::isatty(0) == 1 && libc::isatty(1) == 1 };
        if !tty || std::env::var("TERM").is_ok_and(|t| t == "dumb") {
            return None;
        }
        crossterm::terminal::enable_raw_mode().ok()?;
        let opening = Self {
            over: Arc::default(),
        };
        crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen).ok()?;
        // Where the first frame has it. The cursor waits a row below: the startup query
        // erases the row it is on.
        write(b"\x1b[?25l\x1b[2J\x1b[1;2H\x1b[1mcx\x1b[0m\x1b[2;1H");
        let over = opening.over.clone();
        std::thread::spawn(move || {
            std::thread::sleep(SLOW);
            if let Ok(over) = over.lock() {
                if !*over {
                    write(b"\x1b7\x1b[1;5H\x1b[2mopening\xe2\x80\xa6\x1b[0m\x1b8");
                }
            }
        });
        Some(opening)
    }
    fn end(&self) -> bool {
        self.over
            .lock()
            .is_ok_and(|mut over| !std::mem::replace(&mut *over, true))
    }
    /// The first frame is next: it draws on a blank screen, raw mode and all kept.
    pub(super) fn hand_over(self) {
        if self.end() {
            write(b"\x1b[1;1H\x1b[2K");
        }
    }
}
/// cx failed before its first frame: the shell's screen comes back for the error.
impl Drop for Opening {
    fn drop(&mut self) {
        if self.end() {
            write(b"\x1b[?25h");
            let _ =
                crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen);
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }
}
fn write(bytes: &[u8]) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(bytes).and_then(|()| out.flush());
}
