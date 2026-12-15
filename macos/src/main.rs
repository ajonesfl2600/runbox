//! runbox-mac: answer the workstation's runbox requests from the Mac.
//!
//! The command always runs on the workstation; this is a second place to answer it.
//! One ssh ControlMaster carries the `runbox --attach-list` polls; each answered
//! request runs `ssh -t … runbox --attach` in its own terminal window. The desktop
//! window still opens for every request — whichever side answers first claims it.

mod config;
mod conn;
mod term;

use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use conn::Request;

fn main() -> eframe::Result<()> {
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("runbox-mac: {e}");
            return Ok(());
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 420.0])
            .with_title("runbox"),
        ..Default::default()
    };
    eframe::run_native(
        "runbox-mac",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, cfg.clone())))),
    )
}

/// A request window: either editing the command, or running the attach in a terminal.
struct Window {
    req: Request,
    edited: String,
    phase: Phase,
    last_exit_press: Option<Instant>,
}

enum Phase {
    Edit,
    Running(term::Terminal),
    Done(String),
}

struct App {
    cfg: config::Config,
    windows: Vec<Window>,
    online: bool,
    last_poll: Instant,
    poll_rx: Receiver<Result<Vec<Request>, String>>,
    pending: bool,
    quit: bool,
}

impl App {
    fn new(_cc: &eframe::CreationContext<'_>, cfg: config::Config) -> Self {
        let (tx, rx) = channel();
        // Kick the first poll right away.
        let cfg2 = cfg.clone();
        std::thread::spawn(move || {
            let _ = tx.send(conn::list(&cfg2));
        });
        Self {
            cfg,
            windows: Vec::new(),
            online: true,
            last_poll: Instant::now(),
            poll_rx: rx,
            pending: true,
            quit: false,
        }
    }

    fn spawn_poll(&mut self) {
        if self.pending {
            return;
        }
        self.pending = true;
        let cfg = self.cfg.clone();
        let (tx, rx) = channel();
        self.poll_rx = rx;
        std::thread::spawn(move || {
            let _ = tx.send(conn::list(&cfg));
        });
    }

    fn reconcile(&mut self, reqs: Vec<Request>) {
        // Close windows whose request is gone or no longer waiting (answered elsewhere).
        let ids: Vec<String> = reqs.iter().map(|r| r.id.clone()).collect();
        self.windows.retain(|w| {
            matches!(w.phase, Phase::Running(_) | Phase::Done(_)) || ids.contains(&w.req.id)
        });
        // Open a window for each new waiting request.
        for r in reqs {
            if !self.windows.iter().any(|w| w.req.id == r.id) {
                self.windows.push(Window {
                    edited: r.command.clone(),
                    req: r,
                    phase: Phase::Edit,
                    last_exit_press: None,
                });
            }
        }
    }

    fn start_attach(&mut self, idx: usize) {
        let w = &mut self.windows[idx];
        let id = w.req.id.clone();
        let edited = w.edited.clone();
        let changed = edited != w.req.command;

        // An edited command must be readable on the workstation: upload it to a temp
        // file there, then point --command-file at it. Unedited runs as sent.
        let remote_file = if changed {
            let path = format!("/tmp/runbox-edit-{id}.cmd");
            match upload(&self.cfg, &path, &edited) {
                Ok(()) => Some(path),
                Err(e) => {
                    w.phase = Phase::Done(format!("couldn't upload the edit: {e}"));
                    return;
                }
            }
        } else {
            None
        };

        let argv = conn::attach_argv(&self.cfg, &id, remote_file.as_deref());
        match term::Terminal::spawn(&argv, 100, 30) {
            Ok(t) => w.phase = Phase::Running(t),
            Err(e) => w.phase = Phase::Done(format!("couldn't start the attach: {e}")),
        }
    }
}

/// Upload the edited command to a file on the workstation over the reused connection.
fn upload(cfg: &config::Config, remote_path: &str, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("ssh")
        .arg("-o")
        .arg("BatchMode=yes")
        .arg(cfg.destination())
        .arg(format!("cat > {remote_path}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ssh: {e}"))?;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(text.as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    let out = child.wait_with_output().map_err(|e| format!("wait: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(())
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        // Collect a finished poll.
        if let Ok(res) = self.poll_rx.try_recv() {
            self.pending = false;
            match res {
                Ok(reqs) => {
                    self.online = true;
                    self.reconcile(reqs);
                }
                Err(_) => self.online = false,
            }
        }
        // Poll on the interval (and retry while offline).
        let interval = if self.online {
            self.cfg.poll_secs
        } else {
            self.cfg.retry_secs
        };
        if self.last_poll.elapsed() >= Duration::from_secs(interval) {
            self.last_poll = Instant::now();
            self.spawn_poll();
        }

        // Menu bar.
        let waiting = self
            .windows
            .iter()
            .filter(|w| matches!(w.phase, Phase::Edit))
            .count();
        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("runbox").strong());
                ui.separator();
                let status = if self.online {
                    format!("{waiting} waiting")
                } else {
                    "offline".to_string()
                };
                ui.label(status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Quit").clicked() {
                        self.quit = true;
                    }
                });
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.windows.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(if self.online {
                        "No requests are waiting."
                    } else {
                        "Offline — retrying…"
                    });
                });
            }
        });

        // Request windows.
        let mut to_remove = Vec::new();
        let mut to_start = Vec::new();
        for (idx, w) in self.windows.iter_mut().enumerate() {
            let mut open = true;
            let title = format!("runbox — {}", w.req.id);
            egui::Window::new(title)
                .open(&mut open)
                .resizable(true)
                .default_size([560.0, 380.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(&w.req.id)
                                .strong()
                                .color(egui::Color32::from_rgb(220, 50, 47)),
                        );
                    });
                    ui.separator();
                    let mut done_msg: Option<String> = None;
                    match &mut w.phase {
                        Phase::Edit => {
                            ui.label("Command (edit before running):");
                            ui.add(
                                egui::TextEdit::multiline(&mut w.edited)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_rows(6)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.horizontal(|ui| {
                                if ui.button("Run (Enter)").clicked() {
                                    to_start.push(idx);
                                }
                                if ui.button("Decline (Esc)").clicked() {
                                    decline(&self.cfg, &w.req.id);
                                    to_remove.push(idx);
                                }
                            });
                            // Keys: Enter runs, Shift+Enter newline, Esc declines.
                            let enter =
                                ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                            let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            if enter {
                                to_start.push(idx);
                            }
                            if esc {
                                decline(&self.cfg, &w.req.id);
                                to_remove.push(idx);
                            }
                        }
                        Phase::Running(t) => {
                            if t.pump() {
                                ctx.request_repaint();
                            }
                            // Track the window size so the pty (and the remote shell)
                            // resize with it, like a real terminal.
                            let avail = ui.available_size();
                            let cols = (avail.x / 8.0).max(20.0) as usize;
                            let rows = (avail.y / 16.0).max(5.0) as usize;
                            t.resize(cols, rows);
                            draw_terminal(ui, t);
                            t.auto_confirm();
                            if t.exited() {
                                done_msg = Some("finished".to_string());
                            }
                            ui.horizontal(|ui| {
                                if ui.button("Stop (Ctrl+C)").clicked() {
                                    t.write("\u{3}");
                                }
                                if ui.button("Close").clicked() {
                                    to_remove.push(idx);
                                }
                            });
                            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                // Exit twice within 3 s kills the command.
                                let now = Instant::now();
                                if let Some(prev) = w.last_exit_press {
                                    if now.duration_since(prev) < Duration::from_secs(3) {
                                        t.write("\u{3}");
                                        to_remove.push(idx);
                                    }
                                }
                                w.last_exit_press = Some(now);
                            }
                            ctx.request_repaint_after(Duration::from_millis(50));
                        }
                        Phase::Done(msg) => {
                            ui.label(msg.as_str());
                            if ui.button("Close").clicked() {
                                to_remove.push(idx);
                            }
                        }
                    }
                    if let Some(msg) = done_msg {
                        w.phase = Phase::Done(msg);
                    }
                });
            if !open {
                to_remove.push(idx);
            }
        }
        for idx in to_start {
            self.start_attach(idx);
        }
        to_remove.sort_unstable();
        to_remove.dedup();
        for idx in to_remove.into_iter().rev() {
            self.windows.remove(idx);
        }
    }
}

/// Draw the terminal screen as monospace rows.
fn draw_terminal(ui: &mut egui::Ui, t: &term::Terminal) {
    let (rows, _cursor) = t.screen();
    egui::ScrollArea::vertical()
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for row in rows {
                ui.label(egui::RichText::new(row).monospace());
            }
        });
}

/// Decline a request from the Mac: claim it and answer `n` so the caller gets 125.
fn decline(cfg: &config::Config, id: &str) {
    let argv = conn::attach_argv(cfg, id, None);
    if let Ok(mut child) = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        use std::io::Write;
        if let Some(stdin) = child.stdin.as_mut() {
            let _ = stdin.write_all(b"n\n");
        }
        let _ = child.wait();
    }
}
