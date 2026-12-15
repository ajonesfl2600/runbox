# runbox

A hotkey popup for Linux that runs one shell command in a real terminal, and lets an AI agent or script hand you a command to approve before it runs.

![demo](docs/demo.gif)

## What it does

Press Super+R and a small borderless window opens. Type or paste a command and press Enter. The output shows in a real terminal inside the popup, so `sudo` password prompts, `apt` `[Y/n]` questions, colors, progress bars and Ctrl+C all work. When you're done, Esc closes it.

That's the human side. The other side is for programs.

Any AI coding agent or script that can run a shell command can call `runbox --request "<cmd>"`. The command shows up in the popup for you to read. Nothing runs until you press Enter. You can edit it first, or press Esc to say no. The caller waits, then gets back what the run printed and the command's exit code.

So an agent that hits `sudo apt install ...` doesn't need your password or root. It asks, you look, you decide.

## Quick start

```
sudo apt install libgtk-4-dev libvte-2.91-gtk4-dev
cargo build --release
./install.sh
~/.local/bin/runbox
```

Then bind it to a key (see [Install](#install)).

## Keys

| Key | What it does |
|---|---|
| Enter, Ctrl+Enter, Alt+R, or click **Run** | Run the command |
| Shift+Enter | Start a new line in the command box |
| (while a command runs) | Type answers to its prompts |
| Ctrl+C | Stop the running command |
| Esc | Close when nothing is running (while a command runs, Esc goes to the program) |
| Ctrl+Q, Ctrl+W, Alt+E, or click **Exit** | Close. While a command runs, press it twice within 3 seconds to kill the command and close |
| Ctrl+Shift+C / Ctrl+Shift+V | Copy output / paste into a running command |

The command box wraps a long command so you can read all of it before you run it. It starts 3 lines tall, grows to 6, then scrolls. Wrapping only changes how it looks. What runs is exactly what you typed.

The window has no title bar. To move it, drag the empty space around the command box and buttons, or the status line at the bottom. Dragging in the command box or the terminal selects text, as usual.

There's one Super+R popup. Pressing Super+R again brings back the open one. Each `--request` gets its own window, described below.

## The `--request` contract

```
runbox --request "sudo apt update"
```

1. The command opens in its own window, with a note in bold red asking you to check it. The window opens on top but doesn't take keyboard focus, so if you're typing somewhere else, your keys stay there and can't change the command. Its taskbar entry flashes. (X11. On Wayland the compositor decides.)
2. Click the window when you're ready. It runs only when you press Enter (or Ctrl+Enter, Alt+R, or click Run) in that window. You can edit it first.
3. The caller blocks until the run ends or you close the window.
4. Once the command ends, with any exit code, and the caller has its result, the window closes by itself. The caller already has the full output, so there's nothing left to read there. The plain Super+R popup doesn't do this: it stays open until you close it.
5. On stdout the caller gets the run's text, starting with the `$ command` line. Scrollback is included, up to 10,000 lines. Anything typed at a hidden prompt, like a `sudo` password, never shows up. A short status line (`runbox: exit 0`, `runbox: declined`) goes to stderr.

### Several requests at once

Each request gets its own window and its own terminal, so a second command can wait for you, or run, while a long one is still going. Every caller gets back only its own command's output and exit code. Declining or closing one window doesn't touch the others.

- Each window has an ID. It shows in the title (`Runbox [upgrade]`), and in bold red at the left of the bar and in the status line, so you can tell which command is which. Pick one with `--id`, or runbox picks `r1`, `r2` and so on.
- New windows open a little down and to the right of the last one, so they don't stack. (X11 only. On Wayland the compositor places them.)
- At most 4 requests can be open at once. Past that, `--request` exits `75` with `runbox: busy: 4 requests already open ...` on stderr. An ID that's still open is refused with `75` too. A finished request's window closes by itself, so it never uses up the 4.
- Two requests that pop up while you type don't take focus either. Each waits on top for its click.

### Flags

| Flag | What it does |
|---|---|
| `--request "CMD"` | Open a window with CMD for review. Required for the flags below |
| `--id NAME` | Name the request. 1 to 32 characters from `A-Z a-z 0-9 . _ -` |
| `--json` | Print one JSON object instead of the raw output (see below) |
| `--output-file PATH` | Also write the full output to PATH. The file is created mode `0600`, because output can hold secrets. A relative path starts in the caller's folder |
| `--list` | Print the open requests, one per line: ID, state (`waiting`, `running`, `done`), seconds open and the command's first line, tab-separated. Prints `no open requests` when there are none |
| `--attach [ID]` | Answer a waiting request from this terminal instead of its window, for example over ssh. See [Answer from your phone](#answer-from-your-phone) |

`--json` prints one line when the run ends:

```json
{"id":"upgrade","command":"sudo apt full-upgrade -y","exit_code":0,"status":"ran","started":1762866000,"ended":1762866420,"output":"$ sudo apt full-upgrade -y\n...\n"}
```

- `status` is `ran` (it finished, with any exit code), `declined` (it never ran) or `killed` (a signal ended it, like Ctrl+C, or the window closed mid-run).
- `command` is what actually ran. If you edited it before pressing Enter, it's the edited one.
- `started` and `ended` are Unix seconds. For a declined request, `started` is when the request came in.
- `output` is the same text the caller would get without `--json`. When the window closes mid-run, it's what the command had printed so far.

```bash
runbox --request "sudo apt full-upgrade -y" --id upgrade --json --output-file upgrade.log &
runbox --request "sudo systemctl restart nginx" --id nginx
runbox --list
```

Exit codes:

| Code | Meaning |
|---|---|
| the command's own code | It ran. A command killed by a signal gives 128 + the signal, so Ctrl+C gives 130, like bash |
| `125` | Declined with Esc or Exit, or the window closed before the command finished |
| `75` | Busy: 4 requests are already open, or the `--id` is already open. Try again later |
| `2` | Bad arguments |

Here's a script that asks before it does anything as root:

```bash
#!/usr/bin/env bash
out=$(runbox --request "sudo apt-get install -y ripgrep")
rc=$?
case $rc in
  0)   echo "installed" ;;
  125) echo "the user said no" ;;
  75)  echo "runbox has 4 requests open, try again later" ;;
  *)   echo "failed with exit $rc"; printf '%s\n' "$out" ;;
esac
```

An agent works the same way. Have it run `runbox --request "<cmd>"` through its normal shell tool and read the output and exit code. The call blocks until you act, so give that tool a long enough timeout.

A few things to know. The command runs in your login shell (`$SHELL -lc`), starting in your home folder, not in the caller's folder. If you edit the command, the edited one is what runs, and the first line of the output shows it. The output is plain text with no color codes.

## Answer from your phone

A request waits in a window on your desktop. If you're away from the desk, you can answer it from your phone over ssh.

Setup, once:

1. Install [Tailscale](https://tailscale.com) on the workstation and on the iPhone, and sign both in to the same tailnet.
2. Make sure sshd runs on the workstation.
3. Install an ssh app on the iPhone, like Termius or Blink Shell.

Then, when a request is waiting:

```
ssh ajones@<workstation's tailnet name>
runbox --attach
```

`--attach` lists the waiting requests with their ID, how long they've waited and the command's first line. Pick one by number or ID, or type `q` to quit. `runbox --attach ID` skips the list. If nothing is waiting, it says `No requests are waiting.` and exits 0.

It then shows the full command:

- Enter runs it, right there in your ssh terminal. Prompts work, so you can answer a `sudo` password prompt from the phone.
- `n` (or Esc, then Enter) declines it. The caller gets `125`, same as Esc in the window.

Either way the caller gets the same output, exit code, `--json` fields and `--output-file` it would get from the window, and the window closes. While you're answering, the desktop window says "Answering this on another device" and ignores Enter. A request can only be taken once.

A password you type goes into the command's terminal in your ssh session. It never leaves that session: it isn't shown and isn't in the output the caller gets back.

If the ssh session drops mid-run, the request ends as `killed`, same as closing a running window.

There's no network listener and no new login. You get in through the workstation's own sshd, over Tailscale.

## Install

Build from source. The Rust version is pinned in `rust-toolchain.toml`, so `rustup` picks it up.

```
sudo apt install libgtk-4-dev libvte-2.91-gtk4-dev
cargo build --release
./install.sh
```

`install.sh` needs no sudo and is safe to run again. It puts:

- the binary in `~/.local/bin/runbox`
- the icon in `~/.local/share/icons/hicolor/scalable/apps/`
- `io.github.ajonesfl2600.runbox.desktop` in `~/.local/share/applications/`

The installed `.desktop` file runs the binary by its full path, so the app menu works even if your session's PATH doesn't include `~/.local/bin`. To install a binary from somewhere else, pass its path: `./install.sh ../build/runbox`.

### Bind Super+R on Cinnamon

Set the shortcut's name, command and keys first. Add it to `custom-list` last, because Cinnamon only reloads when that list changes. Pick a `customN` name that isn't taken yet (`gsettings get org.cinnamon.desktop.keybindings custom-list` shows the ones in use).

```
P=org.cinnamon.desktop.keybindings.custom-keybinding:/org/cinnamon/desktop/keybindings/custom-keybindings/custom5/
gsettings set $P name 'Runbox'
gsettings set $P command "$HOME/.local/bin/runbox"
gsettings set $P binding "['<Super>r']"
gsettings set org.cinnamon.desktop.keybindings custom-list "[..., 'custom5']"
```

In the last line, replace `...` with the names that are already in the list.

On other desktops, point any custom shortcut at `~/.local/bin/runbox`.

## Requirements

- GTK 4.18 or newer and VTE 0.80 or newer. Debian 13 ships both.
- A D-Bus session bus (any normal desktop login has one).
- Built and tested on Cinnamon under X11. It should work on other X11 desktops, but I haven't tested them. Wayland is untested too.

## Security notes

runbox is an approval step. It is not a sandbox.

- Once you press Enter, the command runs as you, with your full environment. It can do anything you can.
- The only check is you reading the command. A long one-liner, a `curl ... | sh`, or a base64 blob can hide what it does. If you can't tell what a command does, press Esc.
- The caller gets back everything the run printed. If the command prints a secret, the caller sees it. Hidden prompt input, like a `sudo` password, isn't printed, so it doesn't go back.
- Any program running as your user can send a request. That doesn't give it anything new, since such a program can already run commands as you. What runbox adds is a way for it to ask for things it can't do alone, like `sudo`, with you in the loop.
- Nothing runs without a key press or click in the window. The GUI test checks that a declined command never runs.

## How it's tested

- `cargo test` runs the unit tests.
- `tests/gui_xvfb.sh` is an end-to-end test on a real X11 display. It starts a private Xvfb server, runs muffin (Cinnamon's window manager) and drives runbox with xdotool: real key presses and real clicks. It answers a `[Y/n]` prompt, types a hidden password and checks it's never shown or sent back, presses Ctrl+C, checks every way to run and close, and runs the whole `--request` flow, including decline and a 3,000-line output. It checks that request windows close by themselves after exit 0, exit 3 and Ctrl+C, with the right output and code, and that the plain popup stays open. With xev focused and keys being typed into it, it pops up one request and then two, and checks focus stays put, every key reaches xev, the requests open on top and ask for attention, and each command runs exactly as handed over once clicked. It opens several requests at once and checks each caller gets its own output and exit code (0 and 3), that both run at the same time, that a fifth request past the cap gets 75, that declining one window leaves the others alone, and that `--list`, `--json` (ran, declined, killed) and `--output-file` give the right fields. It clicks Exit idle and mid-run, wraps a 300-character command and checks it runs byte for byte, and drags the window by its bar and its status line, comparing the window's position before and after. It also checks that a drag in the command box or the terminal selects text and leaves the window where it was. It also installs into a throwaway home, launches through the installed `.desktop` file, and checks the window's icon, its 1px border and its background from a screenshot.
- `tests/attach_e2e.py` tests `--attach` end to end. It runs a private Xvfb display and a private session bus, and runs `--attach` in a pty with no session bus address, like an ssh login. It answers a hidden password prompt from the attach terminal and checks the secret never shows and the caller gets the right exit code and JSON. It also checks decline (`125`), nothing waiting, no window process at all, `--attach ID`, that a taken request can't be taken twice, and that a dropped session ends the request as `killed`. It needs `xvfb`, `dbus` and `script` (util-linux). If one is missing it exits 77, which means skipped.
- The GUI test needs `xvfb`, `xdotool`, `x11-utils`, `x11-apps`, `wmctrl`, `muffin`, `dbus`, `desktop-file-utils` and `libglib2.0-bin`. If one is missing it exits 77, which means skipped. A skip is not a pass.
- CI runs formatting, clippy, the unit tests, a release build, the GUI test and the attach test on every pull request, inside a Debian 13 container.

## macOS client

`runbox-mac` (in `macos/`) is a second place to answer the workstation's
runbox requests, for when you're on the Mac instead of at the desktop. The command still
runs on the workstation — the Mac is only another place to approve it. The desktop window
still opens for every request; whichever side answers first claims it, and the other
window closes by itself.

Install it **on the Mac** (it builds natively there):

```bash
cd macos && ./install-macos.sh
```

That builds `runbox-mac`, puts it in `~/.local/bin`, and loads a LaunchAgent so it starts
at login and comes back after sleep. It writes a default config if you don't have one:

```toml
# ~/Library/Application Support/runbox/config.toml
host = "devdesktop.tail472a26.ts.net"   # the workstation's Tailscale name or ssh alias
user = "ajones"
poll_secs = 2
retry_secs = 10
```

It reaches the workstation over one reused ssh ControlMaster connection, key auth only
(the key stays in `~/.ssh` or the keychain, never in the config). Remote Login must be on
on the Mac's target, and the workstation must accept your key. While the link is down the
menu bar shows **offline** and it retries quietly every `retry_secs`.

Each waiting request opens a window: the id in red, the command in an editable box.
**Enter** (or Run) runs it, **Shift+Enter** adds a newline, **Esc** declines (the caller
gets 125). If you edit the command, the edit is uploaded to the workstation and run via
`runbox --attach <id> --command-file`, and the result records the edited command exactly
as an edited desktop run does. Running opens a real terminal in the window for the
attach — sudo prompts and the confirm work there; **Ctrl+C** stops the command, and
**Esc twice within 3 s** kills it and closes. The menu bar shows how many requests are
waiting, online/offline, and Quit.

The Linux side of the edit capability is `runbox --attach [ID] --command-file PATH`
(`-` reads the edited command from stdin); see `tests/attach_e2e.py`. The macOS crate is
pure-Rust egui, so CI cross-checks it for both `aarch64-apple-darwin` and
`x86_64-apple-darwin` on the Linux runner; the real build and test happen on the Mac.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution you submit for inclusion in runbox is dual licensed as above, without any additional terms or conditions.

## Contributing

Bug reports and ideas are welcome as [issues](https://github.com/ajonesfl2600/runbox/issues). Pull requests are welcome too: a good one gets applied with you credited as its author, and it lands in the next release. See the [wiki](https://github.com/ajonesfl2600/runbox/wiki) for how to build and test.
