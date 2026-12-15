//! runbox: Super+R popup that runs one command at a time in a real terminal.
//!
//!   runbox                    open the popup (or bring the open one back)
//!   runbox --request "CMD"    open a window with CMD for the user to review and run;
//!                             waits, prints what the run showed, exits with its code.
//!                             The window opens without taking focus and closes
//!                             itself once the caller has the result
//!   runbox --list             show the open requests
//!
//! One process (the GApplication primary) owns every window. Each `--request`
//! gets its own window, tracked in a `registry::Registry`, and its own answer.

mod attach;
mod cli;
mod registry;
mod result;
mod runner;
mod socket;
mod ui;

use std::cell::RefCell;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk::glib;
use gtk4 as gtk;

use cli::Invocation;
use registry::{MAX_OPEN, Registry, State};
use result::unix_now;
use runner::request_exit;

const APP_ID: &str = "io.github.ajonesfl2600.runbox";

/// The argument a `--request` passes when it has to start the window process
/// itself. That process opens no window of its own: the request opens its own.
/// Not in the usage text: nobody types it.
const SERVE_ARG: &str = "--serve-requests";
/// How long a window process started for a request waits for it before quitting.
const SERVE_GRACE: Duration = Duration::from_secs(10);
/// A synchronous socket call should never wait forever for the GTK main loop. An
/// async --request is different: its answer arrives only after the user decides.
const SOCKET_DISPATCH_TIMEOUT: Duration = Duration::from_secs(600);

const USAGE: &str = "usage:
  runbox                    open the popup
  runbox --request \"CMD\" [--id NAME] [--json] [--output-file PATH]
                            open a window with CMD for review; Enter runs it, Esc declines.
                            Waits, prints the run's output, exits with the command's code.
                            The window opens without taking focus, and closes itself
                            once the command ends and its result is back here.
                            125 = declined or not finished, 75 = busy, 2 = bad arguments.
      --id NAME             label for the window and the result (1-32 of A-Z a-z 0-9 . _ -);
                            left off, runbox picks one (r1, r2, ...)
      --json                print one JSON object instead of the raw output:
                            id, command, exit_code, status (ran|declined|killed),
                            started, ended (unix seconds), output
      --output-file PATH    also write the full output to PATH (created mode 0600)
  runbox --list             show the open requests: id, state, seconds open, command
  runbox --attach [ID]      answer a waiting request from this terminal (e.g. over ssh):
                            pick one, Enter runs it here, n declines. Its caller gets the
                            result exactly as if it ran in the window.
";

/// Every window the primary process owns.
#[derive(Default)]
struct Hub {
    /// The plain Super+R popup, while it's open.
    plain: Option<ui::RunBox>,
    registry: Registry,
    /// Request windows, by their current request id.
    windows: Vec<(String, ui::RunBox)>,
}

fn socket_timeout_for(args: &[String]) -> Option<Duration> {
    match cli::parse(args) {
        Invocation::Request(_) => None,
        _ => Some(SOCKET_DISPATCH_TIMEOUT),
    }
}

fn socket_receive(
    rx: std::sync::mpsc::Receiver<(i32, String, String)>,
    timeout: Option<Duration>,
) -> (i32, String, String) {
    match timeout {
        Some(limit) => rx.recv_timeout(limit).unwrap_or((
            1,
            String::new(),
            "runbox: socket dispatch timeout".to_string(),
        )),
        None => rx.recv().unwrap_or((
            1,
            String::new(),
            "runbox: socket dispatcher stopped".to_string(),
        )),
    }
}

impl Hub {
    fn window(&self, id: &str) -> Option<ui::RunBox> {
        self.windows
            .iter()
            .find(|(open, _)| open == id)
            .map(|(_, runbox)| runbox.clone())
    }

    fn forget(&mut self, id: &str) {
        self.registry.close(id);
        self.windows.retain(|(open, _)| open != id);
    }
}

/// Where a new request goes.
enum Slot {
    /// A finished request window, idle, that takes the new request.
    Reuse(ui::RunBox),
    /// A new window.
    New,
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let serving = args.len() == 1 && args[0] == SERVE_ARG;
    // Answer these here: handing them to the window process would start a window.
    if !serving {
        match cli::parse(&args) {
            Invocation::Help => {
                print!("{USAGE}");
                return glib::ExitCode::SUCCESS;
            }
            Invocation::Bad(got) => {
                eprint!("runbox: bad arguments: {got}\n{USAGE}");
                return glib::ExitCode::from(request_exit::USAGE);
            }
            // No window process means nothing is open. Don't start one to say so.
            Invocation::List => {
                // H2: cross-user list goes over the shared socket (the per-user D-Bus
                // name check below would say "nothing open" for another uid).
                if socket::socket_live()
                    && let Ok((code, out, err)) = socket::call(&args)
                {
                    print!("{out}");
                    eprint!("{err}");
                    return glib::ExitCode::from(u8::try_from(code).unwrap_or(1));
                }
                if !window_process_running().unwrap_or(false) {
                    println!("no open requests");
                    return glib::ExitCode::SUCCESS;
                }
            }
            Invocation::Request(req) => {
                // H2: when the shared socket is live, call the primary over it (works
                // cross-user, where the per-user D-Bus session bus cannot reach it).
                if socket::socket_live() {
                    match socket::call(&args) {
                        Ok((code, out, err)) => {
                            let (err, full) = split_full_output(&err);
                            if let (Some(path), Some(full)) = (&req.output_file, full)
                                && let Err(why) = result::write_private_file(path, full)
                            {
                                eprintln!("runbox: can't write --output-file: {why}");
                            }
                            print!("{out}");
                            eprint!("{err}");
                            return glib::ExitCode::from(u8::try_from(code).unwrap_or(1));
                        }
                        Err(e) => {
                            eprintln!("runbox: {e}");
                            return glib::ExitCode::from(request_exit::NOT_RUN);
                        }
                    }
                }
                // Same-user fallback: the caller must stay a separate process from the
                // window, or it would only return when the window closes.
                if let Err(err) = ensure_window_process() {
                    eprintln!("runbox: {err}");
                    return glib::ExitCode::from(request_exit::NOT_RUN);
                }
            }
            Invocation::Open => {}
            // Runs here, in this terminal: it talks to the window process through
            // the hidden --attach-* calls below.
            Invocation::Attach { id, command_file } => return attach_here(id, command_file),
            // Nothing is open when there's no window process: say so, don't start one.
            Invocation::AttachList => {
                if !window_process_running().unwrap_or(false) {
                    return glib::ExitCode::SUCCESS;
                }
            }
            Invocation::AttachClaim { .. } | Invocation::AttachDone { .. } => {
                if !window_process_running().unwrap_or(false) {
                    eprintln!("runbox: no requests are open");
                    return glib::ExitCode::FAILURE;
                }
            }
        }
    }

    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    // The installed icon's name, so alt-tab and the window list show it.
    app.connect_startup(|_| gtk::Window::set_default_icon_name(APP_ID));

    // GApplication keeps one instance: later launches hand their arguments to it.
    let hub: Rc<RefCell<Hub>> = Rc::default();
    let hub_socket = hub.clone(); // H2: the socket poller's own handle (hub moves into the closure below)
    app.connect_command_line(move |app, caller| {
        let args: Vec<String> = caller
            .arguments()
            .iter()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        if args.len() == 1 && args[0] == SERVE_ARG {
            // Stay up long enough for the request that started us to arrive. Once
            // it has a window, that window keeps the process alive.
            let guard = app.hold();
            glib::timeout_add_local_once(SERVE_GRACE, move || drop(guard));
            return glib::ExitCode::SUCCESS;
        }
        match cli::parse(&args) {
            Invocation::Open => {
                open_plain(app, &hub).present();
                glib::ExitCode::SUCCESS
            }
            Invocation::List => {
                let text = hub.borrow().registry.list_text(unix_now());
                caller.print_literal(&format!("{text}\n"));
                glib::ExitCode::SUCCESS
            }
            Invocation::Request(req) => open_request(app, &hub, req, caller),
            Invocation::AttachList => {
                caller.print_literal(&attach_list_text(&hub.borrow()));
                glib::ExitCode::SUCCESS
            }
            Invocation::AttachClaim { id, pid, edited } => {
                attach_claim(&hub, &id, pid, edited, caller)
            }
            Invocation::AttachDone { id, outcome } => attach_done(&hub, &id, outcome, caller),
            Invocation::Attach { .. } => {
                caller.printerr_literal("runbox: --attach runs in your own terminal, not here\n");
                glib::ExitCode::from(request_exit::USAGE)
            }
            Invocation::Help => {
                caller.print_literal(USAGE);
                glib::ExitCode::SUCCESS
            }
            Invocation::Bad(got) => {
                caller.printerr_literal(&format!("runbox: bad arguments: {got}\n{USAGE}"));
                glib::ExitCode::from(request_exit::USAGE)
            }
        }
    });

    // Shared unix socket so another uid (a confined agent account)
    // can reach this primary even though the D-Bus session bus is per-user. The dispatch
    // marshals onto the GTK main loop and reuses the same hub logic. Synchronous calls
    // (list / attach-*) answer directly; an async --request holds the connection open
    // until the run finishes (see dispatch_socket).
    if serving {
        // H2: a Send channel carries socket requests to a main-loop poller (the hub is Rc,
        // not Send, so it stays on the main thread). The socket worker only sends args.
        let (args_tx, args_rx) = std::sync::mpsc::channel::<(
            Vec<String>,
            std::sync::mpsc::Sender<(i32, String, String)>,
        )>();
        let hub_clone = hub_socket.clone();
        let app_clone = app.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            while let Ok((args, tx)) = args_rx.try_recv() {
                dispatch_socket(
                    &args,
                    &Rc::downgrade(&hub_clone),
                    &app_clone.downgrade(),
                    tx,
                );
            }
            glib::ControlFlow::Continue
        });
        match socket::serve(move |args| {
            let timeout = socket_timeout_for(&args);
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = args_tx.send((args, tx));
            // Synchronous calls answer immediately. An async --request has no caller-side
            // deadline: like the D-Bus path, it waits while the request is waiting for the
            // user, then while the command runs. Request::answer sends through the same tx.
            socket_receive(rx, timeout)
        }) {
            Ok(()) => {
                // We bound the shared socket: this process IS the cross-user hub. Hold the
                // application forever so it keeps listening with no window open. Without
                // this the SERVE_GRACE hold expires, the process exits, and the socket goes
                // stale (connect refused) - which closed the cross-user path.
                std::mem::forget(app.hold());
            }
            Err(_) => {
                // Another primary owns the socket, or this uid cannot bind it. The
                // same-user D-Bus path still works; cross-user needs a group-capable
                // primary. Not an error worth printing on every client launch.
            }
        }
    }

    app.run()
}

/// Socket-side dispatch (H2). Runs on the GTK main loop. Sends (code, stdout, stderr)
/// to `tx` — immediately for synchronous calls, or later via Request::answer for a request.
fn dispatch_socket(
    args: &[String],
    hub_weak: &std::rc::Weak<RefCell<Hub>>,
    app_weak: &glib::WeakRef<gtk::Application>,
    tx: std::sync::mpsc::Sender<(i32, String, String)>,
) {
    let send_tx = tx.clone();
    let send = move |r: (i32, String, String)| {
        let _ = send_tx.send(r);
    };
    let Some(hub) = hub_weak.upgrade() else {
        return send((1, String::new(), "runbox: primary gone".to_string()));
    };
    match cli::parse(args) {
        // Same text as the session-bus path, newline included.
        Invocation::List => send((
            0,
            format!("{}\n", hub.borrow().registry.list_text(unix_now())),
            String::new(),
        )),
        Invocation::AttachList => send((0, attach_list_text(&hub.borrow()), String::new())),
        Invocation::AttachClaim { id, pid, edited } => {
            let Some(window) = hub.borrow().window(&id) else {
                return send((
                    1,
                    String::new(),
                    format!("runbox: no request named {id} is open\n"),
                ));
            };
            let Some(command) = window.claim_remote(pid, edited) else {
                return send((
                    1,
                    String::new(),
                    format!("runbox: request {id} isn't waiting\n"),
                ));
            };
            hub.borrow_mut().registry.set_state(&id, State::Running);
            arm_attach_watch(&window, &id, pid);
            send((0, command, String::new()));
        }
        Invocation::AttachDone { id, outcome } => {
            let Some(window) = hub.borrow().window(&id) else {
                return send((
                    1,
                    String::new(),
                    format!("runbox: no request named {id} is open\n"),
                ));
            };
            let (output, code, status) = match outcome {
                cli::AttachOutcome::Declined => (
                    String::new(),
                    request_exit::NOT_RUN,
                    result::Status::Declined,
                ),
                cli::AttachOutcome::Ran { code, path } => {
                    (read_and_remove(&path), code, result::Status::Ran)
                }
                cli::AttachOutcome::Killed { code, path } => {
                    (read_and_remove(&path), code, result::Status::Killed)
                }
            };
            window.finish_remote(&output, code, status);
            send((0, String::new(), String::new()));
        }
        Invocation::Request(req) => {
            let Some(app) = app_weak.upgrade() else {
                return send((1, String::new(), "runbox: no application".to_string()));
            };
            let now = unix_now();
            let booked = {
                let mut h = hub.borrow_mut();
                let slot = match pick_slot(&mut h, req.id.as_deref()) {
                    Ok(s) => s,
                    Err(why) => {
                        return send((
                            request_exit::BUSY as i32,
                            String::new(),
                            format!("runbox: busy: {why}\n"),
                        ));
                    }
                };
                match h.registry.open(req.id.clone(), &req.command, now) {
                    Ok(id) => (id, slot),
                    Err(why) => {
                        return send((
                            request_exit::BUSY as i32,
                            String::new(),
                            format!("runbox: busy: {why}\n"),
                        ));
                    }
                }
            };
            let (id, slot) = booked;
            let runbox = match slot {
                Slot::Reuse(r) => {
                    r.set_id(&id);
                    r
                }
                Slot::New => {
                    let offset = hub.borrow().registry.offset(&id).unwrap_or((0, 0));
                    let r = ui::RunBox::new(&app, Some(&id), request_watcher(&hub));
                    r.place_at_offset(offset);
                    r
                }
            };
            hub.borrow_mut().windows.push((id.clone(), runbox.clone()));
            // The result returns over the socket when the run finishes (Request::answer).
            let request = ui::Request::new_socket(
                id.clone(),
                req.command.clone(),
                req.json,
                req.output_file.clone(),
                now,
                tx.clone(),
            );
            match runbox.request(&req.command, request) {
                Ok(()) => {
                    runbox.show_without_focus();
                }
                Err(why) => {
                    hub.borrow_mut().forget(&id);
                    runbox.close();
                    send((
                        request_exit::BUSY as i32,
                        String::new(),
                        format!("runbox: busy: {why}\n"),
                    ));
                }
            }
        }
        _ => send((
            request_exit::USAGE as i32,
            String::new(),
            "runbox: unsupported socket invocation\n".to_string(),
        )),
    }
}

/// The plain popup, made when it isn't open.
fn open_plain(app: &gtk::Application, hub: &Rc<RefCell<Hub>>) -> ui::RunBox {
    if let Some(runbox) = hub.borrow().plain.clone() {
        return runbox;
    }
    let weak = Rc::downgrade(hub);
    let watcher: ui::Watcher = Rc::new(move |_, event| {
        if event == ui::Event::Closed
            && let Some(hub) = weak.upgrade()
        {
            hub.borrow_mut().plain = None;
        }
    });
    let runbox = ui::RunBox::new(app, None, watcher);
    hub.borrow_mut().plain = Some(runbox.clone());
    runbox
}

/// Give a request its own window, or answer 75 when there's no room.
fn open_request(
    app: &gtk::Application,
    hub: &Rc<RefCell<Hub>>,
    req: cli::Req,
    caller: &gio::ApplicationCommandLine,
) -> glib::ExitCode {
    // The window process may run in another folder than the caller.
    let output_file = req
        .output_file
        .as_deref()
        .map(|path| resolve(caller.cwd().as_deref(), path));

    let now = unix_now();
    // Decide and book the slot in one borrow, then build windows outside it: a
    // window's watcher borrows the hub too.
    let booked = {
        let mut hub = hub.borrow_mut();
        let slot = match pick_slot(&mut hub, req.id.as_deref()) {
            Ok(slot) => slot,
            Err(why) => return busy(caller, &why),
        };
        match hub.registry.open(req.id.clone(), &req.command, now) {
            Ok(id) => (id, slot),
            Err(why) => return busy(caller, &why),
        }
    };
    let (id, slot) = booked;

    let runbox = match slot {
        Slot::Reuse(runbox) => {
            runbox.set_id(&id);
            runbox
        }
        Slot::New => {
            let offset = hub.borrow().registry.offset(&id).unwrap_or((0, 0));
            let runbox = ui::RunBox::new(app, Some(&id), request_watcher(hub));
            runbox.place_at_offset(offset);
            runbox
        }
    };
    hub.borrow_mut().windows.push((id.clone(), runbox.clone()));

    let request_id = id.clone();
    let request = ui::Request::new(
        caller.clone(),
        id,
        req.command.clone(),
        req.json,
        output_file,
        now,
    );
    match runbox.request(&req.command, request) {
        Ok(()) => {
            // Not present(): that takes keyboard focus, and the person may be
            // typing somewhere else when the request pops up.
            runbox.show_without_focus();
            // Placeholder until the run finishes; anything abnormal reads as not run.
            glib::ExitCode::from(request_exit::NOT_RUN)
        }
        Err(why) => {
            // Shouldn't happen: the window is new or finished. Undo the booking so
            // the id and the slot don't stay taken by a request that isn't there,
            // and drop the window, which was never shown.
            hub.borrow_mut().forget(&request_id);
            runbox.close();
            busy(caller, why)
        }
    }
}

/// Free a slot for a new request: a finished window it can take over, or room for
/// a new one. Err with the reason when the id is taken or all windows are busy.
fn pick_slot(hub: &mut Hub, wanted: Option<&str>) -> Result<Slot, String> {
    // Asking for the id of a finished window takes that window back.
    let reuse = match wanted {
        Some(id) => match hub.registry.state(id) {
            Some(State::Done) => Some(id.to_string()),
            Some(_) => return Err(format!("id in use: {id} (pick another --id)")),
            None => hub.registry.oldest_done(),
        },
        None => hub.registry.oldest_done(),
    };
    if let Some(old) = reuse
        && let Some(runbox) = hub.window(&old)
    {
        hub.forget(&old);
        return Ok(Slot::Reuse(runbox));
    }
    if hub.registry.len() >= MAX_OPEN {
        return Err(format!(
            "{} requests already open, the most runbox allows. Answer or close one, then try again",
            hub.registry.len()
        ));
    }
    Ok(Slot::New)
}

/// Keeps the registry in step with one request window.
fn request_watcher(hub: &Rc<RefCell<Hub>>) -> ui::Watcher {
    let weak = Rc::downgrade(hub);
    Rc::new(move |id, event| {
        let (Some(hub), Some(id)) = (weak.upgrade(), id) else {
            return;
        };
        let mut hub = hub.borrow_mut();
        match event {
            ui::Event::Running => {
                hub.registry.set_state(id, State::Running);
            }
            ui::Event::Done => {
                hub.registry.set_state(id, State::Done);
            }
            ui::Event::Closed => hub.forget(id),
        }
    })
}

fn busy(caller: &gio::ApplicationCommandLine, why: &str) -> glib::ExitCode {
    let why = why.strip_prefix("busy: ").unwrap_or(why);
    caller.printerr_literal(&format!("runbox: busy: {why}\n"));
    glib::ExitCode::from(request_exit::BUSY)
}

/// `path` as the caller meant it: relative paths start in the caller's folder.
fn resolve(cwd: Option<&Path>, path: &str) -> String {
    match cwd {
        Some(cwd) if Path::new(path).is_relative() => cwd.join(path).display().to_string(),
        _ => path.to_string(),
    }
}

/// True when a runbox window process already owns the app's D-Bus name.
fn window_process_running() -> Result<bool, glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let reply = bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(APP_ID,).to_variant()),
        Some(glib::VariantTy::new("(b)").expect("valid type")),
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    )?;
    Ok(reply
        .get::<(bool,)>()
        .map(|(owned,)| owned)
        .unwrap_or(false))
}

fn ensure_window_process() -> Result<(), String> {
    if window_process_running().map_err(|e| format!("no session bus: {e}"))? {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| format!("can't find own binary: {e}"))?;
    Command::new(exe)
        .arg(SERVE_ARG)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("can't start the window: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if window_process_running().unwrap_or(false) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("the window didn't start within 5 s".to_string())
}

// ---- runbox --attach ----
//
// `runbox --attach` runs in the terminal it was typed in (an ssh session from a
// phone, say). It never opens a window: it asks the window process for the
// waiting requests, claims one, runs it right there through util-linux `script`
// (so a sudo or ssh password prompt works in that terminal, and the run is
// recorded), and hands the result back. The window process then answers the
// original `--request` caller exactly as a run in its window would.

/// How often the window process checks that a claiming `--attach` is still alive.
const ATTACH_WATCH: Duration = Duration::from_secs(2);

/// The window process's answer to `--attach-list`: one line per waiting request,
/// `id TAB opened_at TAB command`, the command escaped onto one line.
fn attach_list_text(hub: &Hub) -> String {
    let mut out = String::new();
    for (id, window) in &hub.windows {
        let Some(command) = window.waiting_command() else {
            continue;
        };
        let opened = hub.registry.opened_at(id).unwrap_or(0);
        out += &format!("{id}\t{opened}\t{}\n", escape_line(&command));
    }
    out
}

fn escape_line(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

fn unescape_line(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Where `--attach` records a run of request `id`: the raw `script` log, and the
/// cleaned output it hands back. Both in XDG_RUNTIME_DIR (a per-user tmpfs, 0700).
fn attach_paths(id: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    (
        dir.join(format!("runbox-attach-{id}.log")),
        dir.join(format!("runbox-attach-{id}.out")),
    )
}

/// Watch a claimed request's attaching process: if it dies without reporting (the
/// ssh session dropped), end the request as killed with whatever the run recorded,
/// so its caller never hangs. Used by both the D-Bus and the shared-socket claim paths.
fn arm_attach_watch(window: &ui::RunBox, id: &str, pid: u32) {
    let id_owned = id.to_string();
    let weak = window.clone();
    glib::timeout_add_local(ATTACH_WATCH, move || {
        if weak.remote_pid() != Some(pid) {
            return glib::ControlFlow::Break;
        }
        if Path::new(&format!("/proc/{pid}")).exists() {
            return glib::ControlFlow::Continue;
        }
        let (log, out) = attach_paths(&id_owned);
        let output = std::fs::read(&log)
            .map(|raw| attach::clean_log(&raw))
            .unwrap_or_default();
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_file(&out);
        weak.finish_remote(&output, 129, result::Status::Killed);
        glib::ControlFlow::Break
    });
}

fn attach_claim(
    hub: &Rc<RefCell<Hub>>,
    id: &str,
    pid: u32,
    edited: Option<String>,
    caller: &gio::ApplicationCommandLine,
) -> glib::ExitCode {
    let Some(window) = hub.borrow().window(id) else {
        caller.printerr_literal(&format!("runbox: no request named {id} is open\n"));
        return glib::ExitCode::FAILURE;
    };
    let Some(command) = window.claim_remote(pid, edited) else {
        caller.printerr_literal(&format!(
            "runbox: request {id} isn't waiting (it's running, done, or already taken)\n"
        ));
        return glib::ExitCode::FAILURE;
    };
    hub.borrow_mut().registry.set_state(id, State::Running);
    // If the attach process dies without reporting (the ssh session dropped), end
    // the request as killed with whatever the run recorded, so its caller never hangs.
    arm_attach_watch(&window, id, pid);
    caller.print_literal(&command);
    glib::ExitCode::SUCCESS
}

fn attach_done(
    hub: &Rc<RefCell<Hub>>,
    id: &str,
    outcome: cli::AttachOutcome,
    caller: &gio::ApplicationCommandLine,
) -> glib::ExitCode {
    let Some(window) = hub.borrow().window(id) else {
        caller.printerr_literal(&format!("runbox: no request named {id} is open\n"));
        return glib::ExitCode::FAILURE;
    };
    if window.remote_pid().is_none() {
        caller.printerr_literal(&format!(
            "runbox: request {id} isn't being answered with --attach\n"
        ));
        return glib::ExitCode::FAILURE;
    }
    let (log, _) = attach_paths(id);
    let _ = std::fs::remove_file(&log);
    let (output, code, status) = match outcome {
        cli::AttachOutcome::Declined => (
            String::new(),
            request_exit::NOT_RUN,
            result::Status::Declined,
        ),
        cli::AttachOutcome::Ran { code, path } => {
            (read_and_remove(&path), code, result::Status::Ran)
        }
        cli::AttachOutcome::Killed { code, path } => {
            (read_and_remove(&path), code, result::Status::Killed)
        }
    };
    window.finish_remote(&output, code, status);
    glib::ExitCode::SUCCESS
}

/// Socket answers for --output-file carry the full output after a US in stderr.
/// Returns (stderr to print, full output if present).
fn split_full_output(err: &str) -> (&str, Option<&str>) {
    match err.split_once(socket::US) {
        Some((e, full)) => (e, Some(full)),
        None => (err, None),
    }
}

fn read_and_remove(path: &str) -> String {
    let text = std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let _ = std::fs::remove_file(path);
    text
}

/// One `runbox --attach-*` call to the window process, from this terminal. An ssh
/// session may not have the session bus address set; it's the same user, so the
/// user bus under XDG_RUNTIME_DIR is the one. Cross-user (H2): when the shared socket
/// is live, call it directly instead of the session bus. Returns (success, stdout, stderr).
fn attach_call(args: &[&str]) -> Result<(bool, String, String), String> {
    if socket::socket_live() {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        if let Ok((code, out, err)) = socket::call(&owned) {
            return Ok((code == 0, out, err));
        }
        // socket present but call failed: fall through to the subprocess path
    }
    let exe = std::env::current_exe().map_err(|e| format!("can't find runbox itself: {e}"))?;
    let mut cmd = Command::new(exe);
    cmd.args(args).stdin(Stdio::null());
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
        && let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
    {
        cmd.env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/bus", Path::new(&dir).display()),
        );
    }
    let out = cmd
        .output()
        .map_err(|e| format!("couldn't run runbox: {e}"))?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

fn read_answer(tty: bool) -> Option<String> {
    let mut line = String::new();
    // When the edited command was piped in on stdin (--command-file -), the confirm
    // is read from the controlling terminal instead, so a piped edit still confirms.
    // The normal path reads stdin unbuffered, exactly as before: the run's command
    // inherits this same stdin, so a read-ahead buffer here could swallow its input.
    if tty {
        use std::io::BufRead;
        let f = std::fs::File::open("/dev/tty").ok()?;
        let mut reader = std::io::BufReader::new(f);
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line),
        }
    } else {
        match std::io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line),
        }
    }
}

fn attach_here(want: Option<String>, command_file: Option<String>) -> glib::ExitCode {
    use std::io::Write;
    // runbox#18: an edited command to run (and record) instead of the one as sent.
    // Read it before claiming so the claim records it. `-` reads it from stdin, and
    // the confirm then reads /dev/tty so a piped edit still confirms interactively.
    let from_stdin = command_file.as_deref() == Some("-");
    let edited: Option<String> = match command_file.as_deref() {
        None => None,
        Some("-") => {
            use std::io::Read;
            let mut s = String::new();
            if std::io::stdin().read_to_string(&mut s).is_err() {
                eprintln!("runbox: couldn't read the edited command from stdin");
                return glib::ExitCode::FAILURE;
            }
            Some(s)
        }
        Some(path) => match std::fs::read_to_string(path) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("runbox: couldn't read --command-file {path}: {e}");
                return glib::ExitCode::FAILURE;
            }
        },
    };
    let edited = match edited {
        Some(s) => {
            let s = s.trim_end_matches('\n').to_string();
            if s.trim().is_empty() {
                eprintln!("runbox: the edited command is empty");
                return glib::ExitCode::FAILURE;
            }
            Some(s)
        }
        None => None,
    };
    let listed = match attach_call(&["--attach-list"]) {
        Ok((true, out, _)) => out,
        Ok((_, _, err)) => {
            eprint!("{err}");
            return glib::ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("runbox: {e}");
            return glib::ExitCode::FAILURE;
        }
    };
    let entries: Vec<registry::Entry> = listed
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let id = parts.next()?.to_string();
            let opened_at = parts.next()?.parse().ok()?;
            let command = unescape_line(parts.next()?);
            Some(registry::Entry {
                id,
                command,
                state: State::Waiting,
                opened_at,
            })
        })
        .collect();

    let id = match want {
        Some(id) => id,
        None => {
            if attach::waiting(&entries).is_empty() {
                print!("{}", attach::menu_text(&entries, unix_now()));
                return glib::ExitCode::SUCCESS;
            }
            loop {
                print!("{}", attach::menu_text(&entries, unix_now()));
                let _ = std::io::stdout().flush();
                let Some(line) = read_answer(from_stdin) else {
                    return glib::ExitCode::SUCCESS;
                };
                match attach::parse_pick(&line, &entries) {
                    attach::Pick::Id(id) => break id,
                    attach::Pick::Quit => return glib::ExitCode::SUCCESS,
                    attach::Pick::Bad(why) => println!("{why}"),
                }
            }
        }
    };

    let pid = std::process::id().to_string();
    let mut claim_args: Vec<&str> = vec!["--attach-claim", &id, &pid];
    if let Some(ed) = edited.as_deref() {
        claim_args.push(ed);
    }
    let command = match attach_call(&claim_args) {
        Ok((true, out, _)) => out,
        Ok((_, _, err)) => {
            eprint!("{err}");
            return glib::ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("runbox: {e}");
            return glib::ExitCode::FAILURE;
        }
    };

    let run = loop {
        print!("{}", attach::confirm_text(&command));
        let _ = std::io::stdout().flush();
        // No answer at all (end of input) is a no.
        let Some(line) = read_answer(from_stdin) else {
            break false;
        };
        match attach::parse_answer(&line) {
            attach::Answer::Run => break true,
            attach::Answer::Decline => break false,
            attach::Answer::Unknown => println!("Enter runs it, n declines."),
        }
    };
    if !run {
        let done = attach_call(&["--attach-done", &id, "declined"]);
        println!("Declined. The caller gets 125.");
        return match done {
            Ok((true, _, _)) => glib::ExitCode::SUCCESS,
            _ => glib::ExitCode::FAILURE,
        };
    }

    let (log, out_path) = attach_paths(&id);
    // Exactly what a window runs: the same shell, as a login shell (runner::shell_argv).
    let shell = runner::shell_argv("").remove(0);
    let argv = attach::script_argv(&shell, &log);
    let status = Command::new(&argv[0])
        .args(&argv[1..])
        .env(attach::COMMAND_VAR, &command)
        .status();
    let raw = std::fs::read(&log).unwrap_or_default();
    let (kind, code) = match status {
        Ok(st) => match st.code() {
            Some(c) => ("ran", u8::try_from(c).unwrap_or(1)),
            // script itself was killed; the command may still have finished.
            None => match attach::logged_exit_code(&raw) {
                Some(c) => ("ran", u8::try_from(c).unwrap_or(1)),
                None => ("killed", 129),
            },
        },
        Err(e) => {
            eprintln!("runbox: couldn't run script: {e}");
            ("killed", request_exit::NOT_RUN)
        }
    };
    let output = attach::clean_log(&raw);
    if let Err(e) = write_private(&out_path, &output) {
        eprintln!("runbox: couldn't save the output for the caller: {e}");
    }
    let code_text = code.to_string();
    let out_text = out_path.display().to_string();
    match attach_call(&["--attach-done", &id, kind, &code_text, &out_text]) {
        Ok((true, _, _)) => {}
        Ok((_, _, err)) => eprint!("{err}"),
        Err(e) => eprintln!("runbox: {e}"),
    }
    let _ = std::fs::remove_file(&log);
    glib::ExitCode::from(code)
}

/// Write `text` to `path`, readable by this user only.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_request_has_no_dispatch_deadline() {
        let request = vec!["--request".to_string(), "echo hello".to_string()];
        assert_eq!(socket_timeout_for(&request), None);

        let list = vec!["--list".to_string()];
        assert_eq!(socket_timeout_for(&list), Some(SOCKET_DISPATCH_TIMEOUT));
    }

    #[test]
    fn socket_request_waits_for_a_late_answer() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(25));
            let _ = tx.send((0, "out".to_string(), "err".to_string()));
        });
        assert_eq!(
            socket_receive(rx, None),
            (0, "out".to_string(), "err".to_string())
        );
    }

    #[test]
    fn synchronous_socket_receive_keeps_its_deadline() {
        let (_tx, rx) = std::sync::mpsc::channel::<(i32, String, String)>();
        let got = socket_receive(rx, Some(Duration::ZERO));
        assert_eq!(got.0, 1);
        assert_eq!(got.2, "runbox: socket dispatch timeout");
    }

    #[test]
    fn relative_output_file_starts_in_the_callers_folder() {
        let cwd = Path::new("/home/me/work");
        assert_eq!(resolve(Some(cwd), "out.txt"), "/home/me/work/out.txt");
        assert_eq!(
            resolve(Some(cwd), "logs/out.txt"),
            "/home/me/work/logs/out.txt"
        );
    }

    #[test]
    fn socket_answer_splits_off_the_full_output() {
        let err = format!("runbox: ran\n{}$ seq 1 2\n1\n2\n", socket::US);
        assert_eq!(
            split_full_output(&err),
            ("runbox: ran\n", Some("$ seq 1 2\n1\n2\n"))
        );
    }

    #[test]
    fn socket_answer_without_output_file_is_plain_stderr() {
        assert_eq!(
            split_full_output("runbox: declined\n"),
            ("runbox: declined\n", None)
        );
        assert_eq!(split_full_output(""), ("", None));
    }

    #[test]
    fn socket_answer_keeps_a_separator_inside_the_output() {
        let err = format!("runbox: ran\n{u}a{u}b", u = socket::US);
        assert_eq!(
            split_full_output(&err),
            ("runbox: ran\n", Some(&*format!("a{}b", socket::US)))
        );
    }

    #[test]
    fn absolute_output_file_is_kept() {
        let cwd = Path::new("/home/me/work");
        assert_eq!(resolve(Some(cwd), "/tmp/out.txt"), "/tmp/out.txt");
        // No folder from the caller: the path goes through as given.
        assert_eq!(resolve(None, "out.txt"), "out.txt");
    }

    fn hub_with(open: &[(&str, State)]) -> Hub {
        let mut hub = Hub::default();
        for (i, (id, state)) in open.iter().enumerate() {
            hub.registry
                .open(Some(id.to_string()), "cmd", i as u64)
                .unwrap();
            hub.registry.set_state(id, *state);
        }
        hub
    }

    #[test]
    fn room_left_gives_a_new_window() {
        let mut hub = hub_with(&[("a", State::Running)]);
        assert!(matches!(pick_slot(&mut hub, None), Ok(Slot::New)));
        assert!(matches!(pick_slot(&mut hub, Some("b")), Ok(Slot::New)));
    }

    #[test]
    fn cap_reached_is_busy_with_a_clear_reason() {
        let mut hub = hub_with(&[
            ("a", State::Running),
            ("b", State::Waiting),
            ("c", State::Running),
            ("d", State::Waiting),
        ]);
        let why = pick_slot(&mut hub, None).err().unwrap();
        assert!(why.contains("4 requests already open"), "{why}");
        assert!(pick_slot(&mut hub, Some("e")).is_err());
        // Nothing was dropped to make room.
        assert_eq!(hub.registry.len(), MAX_OPEN);
    }

    #[test]
    fn id_of_a_live_request_is_refused() {
        let mut hub = hub_with(&[("job", State::Waiting)]);
        let why = pick_slot(&mut hub, Some("job")).err().unwrap();
        assert!(why.starts_with("id in use: job"), "{why}");
        assert_eq!(hub.registry.len(), 1);
    }

    #[test]
    fn done_entry_without_a_window_falls_back_to_a_new_one() {
        // The registry says done, but no window is tracked for it (no GTK in a unit
        // test). There's nothing to reuse, so a new window is the answer.
        let mut hub = hub_with(&[("a", State::Done)]);
        assert!(matches!(pick_slot(&mut hub, None), Ok(Slot::New)));
    }
}
