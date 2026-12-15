//! The terminal a request window runs its attach in. A pty carries
//! `ssh -t … runbox --attach`, alacritty_terminal keeps the screen state, and egui
//! draws it and feeds it keys. The Term stays on the UI thread; the pty reader hands
//! bytes over a channel, so nothing terminal-shaped crosses threads.

use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{self, Term};
use alacritty_terminal::vte::ansi::Processor;
use portable_pty::{CommandBuilder, PtySize};

/// The viewport size, as the grid's Dimensions trait wants it.
#[derive(Clone, Copy)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Events the Term raises, forwarded to the UI thread.
#[derive(Clone)]
struct Proxy(Sender<Event>);

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

pub struct Terminal {
    term: Term<Proxy>,
    parser: Processor,
    rx: Receiver<Vec<u8>>,
    events: Receiver<Event>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    pub cols: usize,
    pub rows: usize,
    exited: bool,
    confirmed: bool,
}

impl Terminal {
    /// Spawn `argv` in a pty of the given size.
    pub fn spawn(argv: &[String], cols: usize, rows: usize) -> Result<Self, String> {
        let pty = portable_pty::native_pty_system();
        let pair = pty
            .openpty(PtySize {
                rows: rows as u16,
                cols: cols as u16,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("openpty: {e}"))?;

        let mut cmd = CommandBuilder::new(&argv[0]);
        cmd.args(&argv[1..]);
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("spawn: {e}"))?;
        drop(pair.slave);

        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("pty writer: {e}"))?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("pty reader: {e}"))?;

        let (tx, rx) = channel::<Vec<u8>>();
        thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let (etx, events) = channel::<Event>();
        let term = Term::new(term::Config::default(), &Size { cols, rows }, Proxy(etx));

        Ok(Self {
            term,
            parser: Processor::new(),
            rx,
            events,
            writer,
            child,
            cols,
            rows,
            exited: false,
            confirmed: false,
        })
    }

    /// Feed pending pty bytes and Term events; call once per frame. Returns true when
    /// anything changed so the caller can repaint.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        while let Ok(bytes) = self.rx.try_recv() {
            self.parser.advance(&mut self.term, &bytes);
            changed = true;
        }
        while let Ok(ev) = self.events.try_recv() {
            match ev {
                Event::PtyWrite(s) => {
                    let _ = self.writer.write_all(s.as_bytes());
                    let _ = self.writer.flush();
                }
                Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange => {
                    changed = true;
                }
                Event::Exit => {
                    self.exited = true;
                    changed = true;
                }
                _ => {}
            }
        }
        if !self.exited && self.child.try_wait().ok().flatten().is_some() {
            self.exited = true;
            changed = true;
        }
        changed
    }

    pub fn exited(&self) -> bool {
        self.exited
    }

    /// Send typed text to the pty.
    pub fn write(&mut self, s: &str) {
        let _ = self.writer.write_all(s.as_bytes());
        let _ = self.writer.flush();
    }

    /// Auto-answer the attach confirm once, when it appears on screen.
    pub fn auto_confirm(&mut self) {
        if self.confirmed {
            return;
        }
        let (rows, _) = self.screen();
        if rows.iter().any(|r| r.contains("Enter runs it")) {
            self.confirmed = true;
            self.write("\r");
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.term.resize(Size { cols, rows });
    }

    /// The screen as rows of text, for drawing. The cursor position is returned too.
    pub fn screen(&self) -> (Vec<String>, (usize, usize)) {
        let grid = self.term.grid();
        let mut rows = Vec::new();
        for row in 0..self.rows {
            let mut line = String::new();
            for col in 0..self.cols {
                let cell = &grid[Line(row as i32)][Column(col)];
                line.push(if cell.c == '\0' { ' ' } else { cell.c });
            }
            rows.push(line.trim_end().to_string());
        }
        let cursor = (
            grid.cursor.point.line.0.max(0) as usize,
            grid.cursor.point.column.0,
        );
        (rows, cursor)
    }
}
