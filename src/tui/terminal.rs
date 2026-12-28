use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::{
    cursor::Show,
    event::{DisableBracketedPaste, EnableBracketedPaste},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, TerminalOptions, Viewport, backend::CrosstermBackend};

static ALT_ACTIVE: AtomicBool = AtomicBool::new(false);

fn restore_modes(alt: bool) {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    if alt {
        let _ = execute!(stdout, DisableBracketedPaste, Show, LeaveAlternateScreen);
    } else {
        let _ = execute!(stdout, DisableBracketedPaste, Show);
    }
    let _ = stdout.flush();
}

/// Drop guard restoring raw mode, bracketed paste, cursor, and alternate screen.
pub struct TerminalSession {
    pub alt: bool,
    pub terminal: Terminal<CrosstermBackend<io::Stdout>>,
}

impl TerminalSession {
    pub fn init(inline: bool) -> Result<Self, String> {
        let previous_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_modes(ALT_ACTIVE.load(Ordering::SeqCst));
            previous_hook(info);
        }));

        if let Err(error) = enable_raw_mode() {
            return Err(format!("could not enable raw mode: {error}"));
        }
        let mut stdout = io::stdout();
        let setup = if inline {
            execute!(stdout, EnableBracketedPaste)
        } else {
            execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)
        };
        if let Err(error) = setup {
            let _ = disable_raw_mode();
            return Err(format!("could not initialize terminal modes: {error}"));
        }
        ALT_ACTIVE.store(!inline, Ordering::SeqCst);
        let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
        let viewport = if inline {
            Viewport::Inline(rows.saturating_sub(1).max(1))
        } else {
            Viewport::Fullscreen
        };
        let _ = cols;
        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::with_options(backend, TerminalOptions { viewport }) {
            Ok(terminal) => terminal,
            Err(error) => {
                restore_modes(!inline);
                ALT_ACTIVE.store(false, Ordering::SeqCst);
                return Err(format!("could not initialize terminal: {error}"));
            }
        };
        Ok(Self {
            alt: !inline,
            terminal,
        })
    }

    pub fn restore(&mut self) {
        if !self.alt {
            let _ = self.terminal.show_cursor();
            let mut stdout = io::stdout();
            let _ = write!(stdout, "\r\n");
            let _ = stdout.flush();
        }
        restore_modes(self.alt);
        ALT_ACTIVE.store(false, Ordering::SeqCst);
    }

    pub fn resize_terminal(&mut self, width: u16, height: u16) -> Result<(), String> {
        self.terminal
            .resize(ratatui::layout::Rect::new(0, 0, width, height.max(1)))
            .map_err(|error| format!("could not resize terminal: {error}"))
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.restore();
    }
}
