#!/usr/bin/env bash
# Real X11 end-to-end test for runbox: a private Xvfb display, Cinnamon's window
# manager (muffin), and xdotool sending real key presses and clicks.
#
#   tests/gui_xvfb.sh [path/to/runbox]      (default: target/release/runbox)
#
# RUNBOX_STARTUP_BUDGET_MS sets the startup-time limit (default 400).
#
# Everything runs inside its own D-Bus session, so it never touches the desktop
# you're logged into. Exit 0 = all checks passed, 1 = a check failed,
# 77 = SKIPPED because a tool is missing (that is NOT a pass).
set -uo pipefail

if [[ "${1:-}" != "--inner" ]]; then
    BIN=$(realpath "${1:-target/release/runbox}")
    for tool in Xvfb xdotool xprop xwd wmctrl muffin dbus-run-session gio desktop-file-validate; do
        command -v "$tool" >/dev/null || { echo "SKIPPED: $tool not installed"; exit 77; }
    done
    [[ -x "$BIN" ]] || { echo "FAIL: no binary at $BIN (cargo build --release first)"; exit 1; }
    SCRATCH=${TMPDIR:-/tmp}
    [[ -d "$SCRATCH" ]] || SCRATCH=/tmp
    WORK=$(mktemp -d "$SCRATCH/runbox-gui.XXXXXX")
    DISP=":$((90 + RANDOM % 9))"
    Xvfb "$DISP" -screen 0 1600x1000x24 -nolisten tcp >"$WORK/xvfb.log" 2>&1 &
    XPID=$!
    sleep 0.5
    # muffin refuses to start unless the session says it's X11 (CI has no session).
    DISPLAY="$DISP" XDG_SESSION_TYPE=x11 GDK_BACKEND=x11 GTK_USE_PORTAL=0 \
        dbus-run-session -- "$0" --inner "$BIN" "$WORK"
    rc=$?
    kill "$XPID" 2>/dev/null; wait "$XPID" 2>/dev/null
    if [[ -n "${RUNBOX_GUI_KEEP:-}" ]]; then echo "kept $WORK"; else rm -rf "$WORK"; fi
    exit $rc
fi

BIN=$2
WORK=$3
REPO=$(cd "$(dirname "$0")/.." && pwd)
APP_ID=io.github.ajonesfl2600.runbox
OLD_APP_ID=dev.ajones.runbox
DUMP="$WORK/dump.txt"
PASS=0
FAIL=0

ok()   { echo "PASS  $1"; PASS=$((PASS + 1)); }
bad()  {
    echo "FAIL  $1"; FAIL=$((FAIL + 1))
    echo "      terminal showed:"; grep -v '^\s*$' "$DUMP" 2>/dev/null | tail -6 | sed 's/^/      | /'
    if [[ -n "${REQ_OUT:-}" && -e "$REQ_OUT" ]]; then
        echo "      caller got (rc=${RC:-?}, $(wc -l <"$REQ_OUT") lines):"
        head -4 "$REQ_OUT" | cat -A | cut -c1-100 | sed 's/^/      > /'
        echo "      caller stderr: $(cat "$REQ_ERR" 2>/dev/null)"
    fi
}
check() { if eval "$2"; then ok "$1"; else bad "$1"; fi; }

# Install into a throwaway home, twice to prove a rerun is safe. Every runbox
# started below finds its icon there. The space in the path is on purpose: the
# installed .desktop file has to quote it.
TEST_HOME="$WORK/home dir"
INSTALLED_DESKTOP="$TEST_HOME/.local/share/applications/$APP_ID.desktop"
export XDG_DATA_HOME="$TEST_HOME/.local/share"
# A private request socket. Without it every runbox here talks to the shared hub
# at /run/runbox/hub.sock, which is the real desktop's runbox, so the test's
# requests would pop up on the logged-in desktop.
export RUNBOX_SOCKET="$WORK/hub.sock"
case "$RUNBOX_SOCKET" in
    /run/runbox/*) echo "FAIL  RUNBOX_SOCKET points at the shared hub, refusing to run" >&2; exit 1 ;;
esac
install_twice() {
    for _ in 1 2; do
        HOME="$TEST_HOME" "$REPO/install.sh" "$BIN" >>"$WORK/install.log" 2>&1 || return 1
    done
}
check "install.sh runs twice cleanly" 'install_twice'
check "install.sh put the binary, icon and .desktop in the home" \
    '[[ -x "$TEST_HOME/.local/bin/runbox" \
        && -f "$XDG_DATA_HOME/icons/hicolor/scalable/apps/$APP_ID.svg" \
        && -f "$XDG_DATA_HOME/applications/$APP_ID.desktop" ]]'

# The installed .desktop runs the installed binary by its full path, not "runbox"
# off PATH. Every other line is the repo's file as it is.
check "installed .desktop has Exec= set to the installed binary" \
    'grep -qxF "Exec=\"$TEST_HOME/.local/bin/runbox\"" "$INSTALLED_DESKTOP"'
check "installed .desktop matches the repo's file apart from Exec=" \
    'diff <(grep -v "^Exec=" "$REPO/data/$APP_ID.desktop") <(grep -v "^Exec=" "$INSTALLED_DESKTOP") >/dev/null'
check "installed .desktop passes desktop-file-validate" \
    'desktop-file-validate "$INSTALLED_DESKTOP" >>"$WORK/install.log" 2>&1'

# Upgrade from the old app ID: install.sh removes the old .desktop and icon, so the
# menu doesn't show two entries. Another app's files in the same folders stay put.
UP_HOME="$WORK/home-upgrade"
UP_DATA="$UP_HOME/share"
upgrade_install() {
    mkdir -p "$UP_DATA/applications" "$UP_DATA/icons/hicolor/scalable/apps" || return 1
    printf '[Desktop Entry]\nType=Application\nName=Runbox\nExec=runbox\n' >"$UP_DATA/applications/$OLD_APP_ID.desktop"
    printf '<svg xmlns="http://www.w3.org/2000/svg"/>\n' >"$UP_DATA/icons/hicolor/scalable/apps/$OLD_APP_ID.svg"
    printf '[Desktop Entry]\nType=Application\nName=Other\nExec=other\n' >"$UP_DATA/applications/other.app.desktop"
    printf '<svg xmlns="http://www.w3.org/2000/svg"/>\n' >"$UP_DATA/icons/hicolor/scalable/apps/other.app.svg"
    HOME="$UP_HOME" XDG_DATA_HOME="$UP_DATA" "$REPO/install.sh" "$BIN" >>"$WORK/install.log" 2>&1
}
check "install.sh over an old install runs cleanly" 'upgrade_install'
check "install.sh removed the old $OLD_APP_ID .desktop and icon" \
    '[[ ! -e "$UP_DATA/applications/$OLD_APP_ID.desktop" && ! -e "$UP_DATA/icons/hicolor/scalable/apps/$OLD_APP_ID.svg" ]]'
check "install.sh put the new $APP_ID .desktop and icon in place of them" \
    '[[ -f "$UP_DATA/applications/$APP_ID.desktop" ]] && cmp -s "$REPO/data/icons/hicolor/scalable/apps/$APP_ID.svg" "$UP_DATA/icons/hicolor/scalable/apps/$APP_ID.svg"'
check "install.sh left another app's .desktop and icon alone" \
    '[[ -f "$UP_DATA/applications/other.app.desktop" && -f "$UP_DATA/icons/hicolor/scalable/apps/other.app.svg" ]]'
check "only one Runbox entry in the upgraded menu" \
    '[[ "$(grep -lx "Name=Runbox" "$UP_DATA/applications/"*.desktop | wc -l)" == 1 ]]'

# A home with every character the Exec= quoting rules care about still gives a valid file.
ODD_HOME="$WORK/odd \"home\" \$x \`y\` 100% \\z"
check "install.sh quotes an awkward home path in Exec= (still valid)" \
    'mkdir -p "$ODD_HOME" && HOME="$ODD_HOME" XDG_DATA_HOME="$ODD_HOME/share" "$REPO/install.sh" "$BIN" >>"$WORK/install.log" 2>&1 \
        && desktop-file-validate "$ODD_HOME/share/applications/$APP_ID.desktop" >>"$WORK/install.log" 2>&1'

# A relative binary path means the caller's folder, not the repo.
REL_HOME="$WORK/home-rel"
mkdir -p "$WORK/elsewhere/build"
cp "$BIN" "$WORK/elsewhere/build/runbox"
check "install.sh run from another folder takes a relative path from there" \
    '(cd "$WORK/elsewhere" && HOME="$REL_HOME" XDG_DATA_HOME="$REL_HOME/share" "$REPO/install.sh" build/runbox >>"$WORK/install.log" 2>&1) \
        && cmp -s "$BIN" "$REL_HOME/.local/bin/runbox"'
NONE_HOME="$WORK/home-none"
(cd "$WORK/elsewhere" && HOME="$NONE_HOME" XDG_DATA_HOME="$NONE_HOME/share" "$REPO/install.sh" build/missing >"$WORK/missing.out" 2>&1)
MISSING_RC=$?
check "install.sh refuses a missing binary (exit 1, installs nothing)" \
    '[[ "$MISSING_RC" == 1 && ! -e "$NONE_HOME" ]] && grep -qF "$WORK/elsewhere/build/missing" "$WORK/missing.out"'

muffin --replace >"$WORK/muffin.log" 2>&1 &
MUFFIN=$!
for _ in $(seq 50); do wmctrl -m >/dev/null 2>&1 && break; sleep 0.1; done

APP_PID=""
WID=""

launch() {
    rm -f "$DUMP"
    local t0 t1
    t0=$(date +%s%N)
    RUNBOX_DUMP="$DUMP" SHELL=/bin/bash "$BIN" >"$WORK/app.log" 2>&1 &
    APP_PID=$!
    WID=""
    for _ in $(seq 500); do
        WID=$(xdotool search --onlyvisible --name '^Runbox$' 2>/dev/null | head -1)
        [[ -n "$WID" ]] && break
        sleep 0.01
    done
    t1=$(date +%s%N)
    STARTUP_MS=$(( (t1 - t0) / 1000000 ))
    sleep 0.3
}

# Every runbox window: the plain popup ("Runbox") and request windows ("Runbox [id]").
# xdotool matches names without case, and a tooltip is a window called "runbox",
# so check the exact title again.
window_count() {
    xdotool search --onlyvisible --name '^Runbox($| \[)' getwindowname %@ 2>/dev/null | grep -cE '^Runbox($| \[)'
}
app_alive() { kill -0 "$APP_PID" 2>/dev/null; }

# Wait for the dump (written when each command ends) to contain a pattern.
wait_for() {
    local pattern=$1 limit=${2:-50}
    for _ in $(seq "$limit"); do
        grep -qF -- "$pattern" "$DUMP" 2>/dev/null && return 0
        sleep 0.1
    done
    return 1
}

# "R G B" of one pixel in an xwd dump. The header is big-endian; the pixels are
# 32-bit little-endian (B G R x), which is what Xvfb at depth 24 writes.
xwd_pixel() {
    local file=$1 x=$2 y=$3 h
    read -r -a h < <(od -An -v -tu4 --endian=big -N100 "$file" | tr -s ' \n' ' ')
    (( h[7] == 0 && h[11] == 32 )) || { echo "unexpected xwd format"; return 1; }
    local offset=$(( h[0] + h[19] * 12 + y * h[12] + x * 4 ))
    od -An -tu1 -j "$offset" -N3 "$file" | awk '{ print $3, $2, $1 }'
}

# The border must be colour: black, white and grey backgrounds all have r = g = b.
is_colour() {
    local r g b
    read -r r g b <<<"$1"
    local hi=$(( r > g ? (r > b ? r : b) : (g > b ? g : b) ))
    local lo=$(( r < g ? (r < b ? r : b) : (g < b ? g : b) ))
    (( hi - lo > 60 ))
}

type_cmd() { rm -f "$DUMP" "$DUMP.input"; xdotool type --delay 8 -- "$1"; }

# Run and Exit are both 72 px wide, at the right end of the bar (1px border + 6px
# padding + 6px between them). These are their centres, from the window's top left.
run_xy()  { echo $((WIDTH - 7 - 72 - 6 - 36)) 20; }
exit_xy() { echo $((WIDTH - 7 - 36)) 20; }

# Click at a point given relative to the window's top left.
click_at() {
    eval "$(xdotool getwindowgeometry --shell "$WID")"
    xdotool mousemove $((X + $1)) $((Y + $2)) sleep 0.2 click 1
}
click_run()  { eval "$(xdotool getwindowgeometry --shell "$WID")"; click_at $(run_xy); }
click_exit() { eval "$(xdotool getwindowgeometry --shell "$WID")"; click_at $(exit_xy); }

# The window's top left on the screen, as "X Y".
win_xy() { eval "$(xdotool getwindowgeometry --shell "$WID")"; echo "$X $Y"; }

# A real mouse drag from (x1, y1) to (x2, y2), relative to the window's top left
# when the drag starts. It moves in steps, like a hand, so GTK sees a drag.
drag() {
    eval "$(xdotool getwindowgeometry --shell "$WID")"
    local x1=$((X + $1)) y1=$((Y + $2)) x2=$((X + $3)) y2=$((Y + $4)) i
    xdotool mousemove "$x1" "$y1" sleep 0.2 mousedown 1
    for i in $(seq 1 12); do
        xdotool mousemove $((x1 + (x2 - x1) * i / 12)) $((y1 + (y2 - y1) * i / 12))
        sleep 0.03
    done
    sleep 0.2
    xdotool mouseup 1
    sleep 0.5
}

# Did the window move at least 50 px both ways between two win_xy readings?
moved_50() {
    local x0 y0 x1 y1
    read -r x0 y0 <<<"$1"; read -r x1 y1 <<<"$2"
    local dx=$(( x1 > x0 ? x1 - x0 : x0 - x1 )) dy=$(( y1 > y0 ? y1 - y0 : y0 - y1 ))
    (( dx >= 50 && dy >= 50 ))
}

# One value from the command-box report runbox writes (RUNBOX_DUMP set) just
# before it runs a command: lines, overflow, vscroll, box_height, window_width.
input_val() { sed -n "s/^$1=//p" "$DUMP.input" 2>/dev/null; }

# ---------------------------------------------------------------------------
# Arguments that must answer and exit without ever starting a window.
timeout 5 "$BIN" --help >/dev/null 2>&1; HELP_RC=$?
timeout 5 "$BIN" --bogus >/dev/null 2>&1; BOGUS_RC=$?
timeout 5 "$BIN" --request >/dev/null 2>&1; NOARG_RC=$?
timeout 5 "$BIN" --request ls --id "a b" >/dev/null 2>&1; BADID_RC=$?
timeout 5 "$BIN" --json >/dev/null 2>&1; JSONONLY_RC=$?
timeout 5 "$BIN" --list >"$WORK/list0.out" 2>&1; LIST0_RC=$?
check "--help exits 0 without a window" '[[ "$HELP_RC" == 0 && "$(window_count)" == 0 ]]'
check "bad arguments exit 2 without a window" '[[ "$BOGUS_RC" == 2 && "$NOARG_RC" == 2 && "$(window_count)" == 0 ]]'
check "a bad --id, or --json with no --request, exits 2" '[[ "$BADID_RC" == 2 && "$JSONONLY_RC" == 2 && "$(window_count)" == 0 ]]'
check "--list with nothing running says so (exit 0, no window)" \
    '[[ "$LIST0_RC" == 0 && "$(cat "$WORK/list0.out")" == "no open requests" && "$(window_count)" == 0 ]]'

# ---------------------------------------------------------------------------
launch
check "window appears (startup ${STARTUP_MS} ms)" '[[ -n "$WID" ]]'
# A shared CI box is slower and noisier than a desktop, so CI may raise the budget.
STARTUP_BUDGET_MS=${RUNBOX_STARTUP_BUDGET_MS:-400}
check "startup under ${STARTUP_BUDGET_MS} ms (${STARTUP_MS} ms)" '(( STARTUP_MS < STARTUP_BUDGET_MS ))'
check "window is borderless (frame extents 0)" \
    '[[ "$(xprop -id "$WID" _NET_FRAME_EXTENTS 2>/dev/null)" =~ "= 0, 0, 0, 0" || "$(xprop -id "$WID" _NET_FRAME_EXTENTS 2>/dev/null)" == *"not found"* ]]'
check "window has keyboard focus on open" '[[ "$(xdotool getactivewindow 2>/dev/null)" == "$WID" ]]'

# A 1px accent border on all four edges, so the window shows on black and on white.
eval "$(xdotool getwindowgeometry --shell "$WID")"
# The first frame can land a little after the window maps; until then it reads black.
for _ in $(seq 30); do
    xwd -silent -id "$WID" -out "$WORK/window.xwd"
    TOP=$(xwd_pixel "$WORK/window.xwd" $((WIDTH / 2)) 0)
    [[ "$TOP" != "0 0 0" ]] && break
    sleep 0.1
done
BOTTOM=$(xwd_pixel "$WORK/window.xwd" $((WIDTH / 2)) $((HEIGHT - 1)))
LEFT=$(xwd_pixel "$WORK/window.xwd" 0 $((HEIGHT / 2)))
RIGHT=$(xwd_pixel "$WORK/window.xwd" $((WIDTH - 1)) $((HEIGHT / 2)))
INSIDE=$(xwd_pixel "$WORK/window.xwd" $((WIDTH / 2)) 1)
echo "      edge pixels: top=$TOP bottom=$BOTTOM left=$LEFT right=$RIGHT, 1px in=$INSIDE"
check "border: all four edges are one colour" '[[ "$TOP" == "$BOTTOM" && "$TOP" == "$LEFT" && "$TOP" == "$RIGHT" ]]'
check "border: edge colour is not black, white or grey" 'is_colour "$TOP"'
check "border: exactly 1px (the next pixel in is not the border)" '[[ -n "$INSIDE" && "$INSIDE" != "$TOP" ]]'

# Inside the border, in the bar's padding above the entry, nothing but the window's
# own background is drawn. Without GTK's "background" class that spot is 0 0 0.
# The same background shows in the bottom-left corner, under the status line.
# GTK fades the first frame in, so give the paint up to 3 s to settle on one colour.
for _ in $(seq 30); do
    xwd -silent -id "$WID" -out "$WORK/background.xwd"
    BAR_BG=$(xwd_pixel "$WORK/background.xwd" $((WIDTH / 2)) 3)
    CORNER_BG=$(xwd_pixel "$WORK/background.xwd" 2 $((HEIGHT - 2)))
    [[ "$BAR_BG" == "$CORNER_BG" ]] && break
    sleep 0.1
done
echo "      background pixels: bar=$BAR_BG bottom-left=$CORNER_BG"
check "window background: bar area is painted, not 0 0 0" '[[ -n "$BAR_BG" && "$BAR_BG" != "0 0 0" ]]'
check "window background: bar area matches the window corner (both the background)" \
    '[[ "$BAR_BG" == "$CORNER_BG" ]] && ! is_colour "$BAR_BG"'

check "window carries an icon (_NET_WM_ICON)" \
    '[[ "$(xprop -id "$WID" _NET_WM_ICON 2>/dev/null)" == *"Icon ("* ]]'
check "WM_CLASS matches the .desktop StartupWMClass" \
    'xprop -id "$WID" WM_CLASS | grep -qF "\"$(sed -n "s/^StartupWMClass=//p" "$REPO/data/$APP_ID.desktop")\""'

# Output shows in the window
type_cmd "echo hello-runbox"; xdotool key Return
check "Enter runs the command and output shows" 'wait_for "hello-runbox" && grep -qF "[exit 0]" "$DUMP"'
sleep 0.5
check "plain window stays open after a command finishes" 'app_alive && [[ "$(window_count)" == 1 && "$(xdotool getactivewindow 2>/dev/null)" == "$WID" ]]'

# apt-style [Y/n] prompt answered in the popup
type_cmd "printf 'Continue? [Y/n] '; read a; echo got:\$a"; xdotool key Return
sleep 0.8
xdotool type --delay 8 "y"; xdotool key Return
check "a [Y/n] prompt is answered in the window" 'wait_for "got:y"'

# sudo-style hidden password prompt
type_cmd "read -s -p 'Password: ' p; echo; echo len:\${#p}"; xdotool key Return
sleep 0.8
xdotool type --delay 8 "hunter2"; xdotool key Return
check "hidden password prompt works (len 7)" 'wait_for "len:7"'
check "typed password is not echoed" '! grep -qF "hunter2" "$DUMP"'

# Ctrl+C interrupts the running command
type_cmd "sleep 30; echo should-not-print"; xdotool key Return
sleep 0.8
xdotool key ctrl+c
check "Ctrl+C interrupts the command" 'wait_for "[killed by signal 2]" 30 && ! grep -qxF "should-not-print" "$DUMP"'

# A failing command reports its exit code
type_cmd "exit 3"; xdotool key Return
check "non-zero exit is reported" 'wait_for "[exit 3]"'

# Other ways to run
type_cmd "echo via-alt-r"; xdotool key alt+r
check "Alt+R runs" 'wait_for "via-alt-r"'
type_cmd "echo via-ctrl-enter"; xdotool key ctrl+Return
check "Ctrl+Enter runs" 'wait_for "via-ctrl-enter"'

type_cmd "echo via-click"
click_run
check "clicking the Run button runs" 'wait_for "via-click"'

# Super+R again: the running instance comes back, no second window
"$BIN" >/dev/null 2>&1 &
SECOND=$!
sleep 1.5
check "second launch reuses the window (1 window)" '[[ "$(window_count)" == 1 ]]'
check "second launch process exits" '! kill -0 "$SECOND" 2>/dev/null'

# Esc while a command runs goes to the program, not the window
type_cmd "sleep 2"; xdotool key Return
sleep 0.5
xdotool key Escape
sleep 0.3
check "Esc while running does not close" 'app_alive && [[ "$(window_count)" == 1 ]]'
wait_for "[exit 0]" 40 || true

# Ctrl+W while running needs a second press, and kills the command
type_cmd "sleep 31.7"; xdotool key Return
sleep 0.8
xdotool key ctrl+w
sleep 0.4
check "first Ctrl+W while running keeps the window" 'app_alive'
xdotool key ctrl+w
sleep 1
check "second Ctrl+W closes the window" '! app_alive'
check "second Ctrl+W kills the running command" '! pgrep -f "sleep 31.7" >/dev/null'

# Esc when idle closes
launch
xdotool key Escape
sleep 0.8
check "Esc when idle closes" '! app_alive'

# Ctrl+Q when idle closes
launch
xdotool key ctrl+q
sleep 0.8
check "Ctrl+Q when idle closes" '! app_alive'

# ---------------------------------------------------------------------------
# The Exit button. It takes the same path as Ctrl+Q.
launch
click_exit
sleep 0.8
check "Exit button when idle closes" '! app_alive'

# While a command runs, Exit needs a second press. The first click must not take
# keyboard focus off the terminal, so the program still gets what you type.
launch
type_cmd "read x; touch $WORK/exit-got-\$x; sleep 31.9"; xdotool key Return
sleep 0.8
click_exit
sleep 0.3
check "first Exit click while running keeps the window" 'app_alive && [[ "$(window_count)" == 1 ]]'
xdotool type --delay 8 "z"; xdotool key Return
sleep 0.5
check "after one Exit click the running command still gets keys" '[[ -e "$WORK/exit-got-z" ]]'
check "first Exit click does not kill the command" 'pgrep -f "sleep 31.9" >/dev/null'
click_exit
sleep 1
check "second Exit click within 3 s closes the window" '! app_alive'
check "second Exit click kills the running command" '! pgrep -f "sleep 31.9" >/dev/null'

# ---------------------------------------------------------------------------
# The command box wraps. What runs is what was typed, byte for byte.
launch
WIDTH0=$WIDTH
type_cmd "echo short-one"; xdotool key Return
wait_for "short-one" || true
SHORT_H=$(input_val box_height)
check "a one-line command takes one line" '[[ "$(input_val lines)" == 1 ]]'

WRAP_PRE="printf '%s' '"
WRAP_POST="' > $WORK/wrap.out"
WRAP_NEED=$(( 300 - ${#WRAP_PRE} - ${#WRAP_POST} ))
WRAP_PAYLOAD=""
for i in $(seq 1 100); do WRAP_PAYLOAD+="wrap$(printf %03d "$i") "; done
WRAP_PAYLOAD=${WRAP_PAYLOAD:0:WRAP_NEED}
WRAP_CMD="$WRAP_PRE$WRAP_PAYLOAD$WRAP_POST"
type_cmd "$WRAP_CMD"
click_run
wait_for "[exit 0]" || true
echo "      300-char command: lines=$(input_val lines) overflow=$(input_val overflow) box_height=$(input_val box_height) (one line: $SHORT_H)"
check "the 300-character command is 300 characters" '[[ "${#WRAP_CMD}" == 300 ]]'
check "a 300-character command wraps onto several lines" '(( $(input_val lines) >= 3 ))'
check "nothing runs off the box sideways (no horizontal overflow)" '[[ "$(input_val overflow)" == 0 ]]'
check "the box grew taller for it" '(( $(input_val box_height) > SHORT_H ))'
check "the window keeps its width" '[[ "$(input_val window_width)" == "$WIDTH0" ]] && eval "$(xdotool getwindowgeometry --shell "$WID")" && [[ "$WIDTH" == "$WIDTH0" ]]'
check "Run runs the wrapped command exactly (no newline added)" 'cmp -s <(printf "%s" "$WRAP_PAYLOAD") "$WORK/wrap.out"'
check "the \$ echo line is the command, byte for byte" 'grep -qxF -- "\$ $WRAP_CMD" "$DUMP"'

# WordChar: one long word with no spaces still wraps.
LONG_WORD=$(printf 'q%.0s' $(seq 1 250))
type_cmd "echo $LONG_WORD"; xdotool key Return
check "a long word with no spaces runs" 'wait_for "$LONG_WORD"'
check "a long word with no spaces wraps too (WordChar)" '(( $(input_val lines) >= 2 )) && [[ "$(input_val overflow)" == 0 ]]'

# Shift+Enter puts in a newline. The two-line command runs as typed.
type_cmd "echo line-one"; xdotool key shift+Return; xdotool type --delay 8 "echo line-two"
xdotool key Return
check "Shift+Enter makes a two-line command" 'wait_for "[exit 0]" && [[ "$(input_val lines)" == 2 ]]'
check "both lines run, in order" 'grep -qx "line-one" "$DUMP" && grep -qx "line-two" "$DUMP" && grep -A1 -xF "\$ echo line-one" "$DUMP" | grep -qx "echo line-two"'

# The box grows to about 6 lines, then scrolls instead of growing.
type_cmd "echo L1"
for i in $(seq 2 10); do xdotool key shift+Return; xdotool type --delay 8 "echo L$i"; done
xdotool key Return
wait_for "L10" || true
echo "      10-line command: box_height=$(input_val box_height) vscroll=$(input_val vscroll)"
check "a 10-line command runs all 10 lines" 'grep -qx "L1" "$DUMP" && grep -qx "L10" "$DUMP"'
check "the box stops growing and scrolls (10 lines)" '(( $(input_val vscroll) > 0 ))'

# ---------------------------------------------------------------------------
# Dragging. The bar's empty space and the status line move the window. A drag in
# the command box selects text, and a drag in the terminal selects output.

# Command box: drag from the start of the text across it, then type over the
# selection. If the drag selected the text, only the new command is left.
type_cmd "echo dragsel-abcdef"
G0=$(win_xy)
drag 10 22 $((WIDTH / 2)) 22
G1=$(win_xy)
check "a drag in the command box does not move the window" '[[ "$G0" == "$G1" ]]'
xdotool type --delay 8 "echo SELREPLACED"; xdotool key Return
check "a drag in the command box selects its text" 'wait_for "SELREPLACED" && grep -qx "SELREPLACED" "$DUMP" && ! grep -qF dragsel "$DUMP"'

# Terminal: fill it with one word, drag across the middle, copy, and paste it
# back into a command that checks what it got.
type_cmd 'for i in $(seq 60); do echo SELROW; done'; xdotool key Return
wait_for "[exit 0]" || true
G0=$(win_xy)
drag 20 $((HEIGHT / 2)) $((WIDTH - 40)) $((HEIGHT / 2 + 50))
G1=$(win_xy)
check "a drag in the terminal does not move the window" '[[ "$G0" == "$G1" ]]'
xdotool key ctrl+shift+c
click_at 200 22; xdotool key ctrl+a
rm -f "$DUMP" "$DUMP.input"
xdotool type --delay 8 "printf '%s' '"; xdotool key ctrl+v
xdotool type --delay 8 "' | grep -q SELROW && echo SEL-OK-\$((6*7))"; xdotool key Return
check "a drag in the terminal selects its output" 'wait_for "[exit" && grep -qx "SEL-OK-42" "$DUMP"'

# The handles: the bar's padding above the command box, and the status line.
G0=$(win_xy)
drag $((WIDTH / 2)) 3 $((WIDTH / 2 + 120)) 93
G1=$(win_xy)
echo "      bar drag: $G0 -> $G1"
check "dragging the bar moves the window (50 px or more)" 'moved_50 "$G0" "$G1"'
eval "$(xdotool getwindowgeometry --shell "$WID")"
G0=$(win_xy)
drag $((WIDTH / 2)) $((HEIGHT - 6)) $((WIDTH / 2 - 100)) $((HEIGHT - 76))
G1=$(win_xy)
echo "      status-line drag: $G0 -> $G1"
check "dragging the status line moves the window (50 px or more)" 'moved_50 "$G0" "$G1"'
check "the moved window keeps its size" 'eval "$(xdotool getwindowgeometry --shell "$WID")" && [[ "$WIDTH" == "$WIDTH0" ]]'
type_cmd "echo after-move"; xdotool key Return
check "the moved window still runs commands" 'wait_for "after-move"'
xdotool key Escape
sleep 0.8
check "the moved window closes on Esc" '! app_alive'

# ---------------------------------------------------------------------------
# runbox --request: a caller puts a command in the box; it runs only on Enter.
REQ_OUT="$WORK/req.out"; REQ_ERR="$WORK/req.err"

# A request window opens without focus, so request_bg clicks into it the way a
# person would (windowactivate), and keys typed after it land there.
request_bg() {
    rm -f "$REQ_OUT" "$REQ_ERR"
    RUNBOX_DUMP="$DUMP" SHELL=/bin/bash "$BIN" --request "$1" >"$REQ_OUT" 2>"$REQ_ERR" &
    RPID=$!
    WID=""
    for _ in $(seq 300); do
        WID=$(xdotool search --onlyvisible --name '^Runbox \[' 2>/dev/null | head -1)
        [[ -n "$WID" ]] && break
        sleep 0.01
    done
    sleep 0.4
    [[ -n "$WID" ]] && xdotool windowactivate --sync "$WID" 2>/dev/null
    sleep 0.2
}

# Wait for the requesting process to exit; sets RC (999 = still waiting).
wait_rc() {
    local limit=${1:-50}
    RC=999
    for _ in $(seq "$limit"); do
        if ! kill -0 "$RPID" 2>/dev/null; then wait "$RPID"; RC=$?; return; fi
        sleep 0.1
    done
}

# Live runbox processes, oldest first. A zombie doesn't count: it has exited.
# The window process is started detached, so once the request that started it
# exits it belongs to PID 1. In a CI job container PID 1 is `tail -f /dev/null`,
# which never reaps, so an exited window process lingers there as a zombie that
# `pgrep -x runbox` still matches. A desktop session's init reaps it at once.
#
# Only this test's own runbox processes count: each one inherits the private
# RUNBOX_SOCKET. A real runbox on the same machine (the desktop's own hub, any
# account) doesn't carry it, so it's never listed, never counted and never stopped.
ours() { tr '\0' '\n' <"/proc/$1/environ" 2>/dev/null | grep -qxF "RUNBOX_SOCKET=$RUNBOX_SOCKET"; }
live_runbox() {
    local pid
    for pid in $(ps -C runbox -o pid=,stat= --sort=start_time | awk '$2 !~ /^Z/ { print $1 }'); do
        ours "$pid" && echo "$pid"
    done
}
window_pid() { live_runbox | tail -n 1; }

# live_runbox itself: it must still see a live runbox and must drop one that has
# exited, whether or not anything reaped it. A copy of sleep named runbox stands in.
mkdir -p "$WORK/fake-bin"; cp "$(command -v sleep)" "$WORK/fake-bin/runbox"
"$WORK/fake-bin/runbox" 30 & FAKE_LIVE=$!
( "$WORK/fake-bin/runbox" 0 & echo $! >"$WORK/fake-orphan.pid" )
sleep 0.5
FAKE_ORPHAN=$(cat "$WORK/fake-orphan.pid")
echo "      exited orphan runbox $FAKE_ORPHAN: state $(ps -o stat= -p "$FAKE_ORPHAN" || echo gone)"
check "live_runbox lists a live runbox process" 'grep -qx "$FAKE_LIVE" <<<"$(live_runbox)"'
check "live_runbox drops an orphan that exited (zombie or reaped)" '! grep -qx "$FAKE_ORPHAN" <<<"$(live_runbox)"'
kill "$FAKE_LIVE"; wait "$FAKE_LIVE" 2>/dev/null
env -u RUNBOX_SOCKET "$WORK/fake-bin/runbox" 30 & FAKE_OTHER=$!
sleep 0.3
check "live_runbox ignores a runbox that isn't this test's (the real desktop one)" '! grep -qx "$FAKE_OTHER" <<<"$(live_runbox)"'
kill "$FAKE_OTHER"; wait "$FAKE_OTHER" 2>/dev/null
check "live_runbox drops a runbox that was killed" '! grep -qx "$FAKE_LIVE" <<<"$(live_runbox)"'

# Cold start: no window open, the request opens one and gets the answer back.
check "no window before the first request" '[[ "$(window_count)" == 0 ]]'
request_bg "echo req-out; printf 'Name? '; read n; echo hi:\$n"
check "request: a request with no --id gets a generated one in the title" \
    '[[ -n "$(xdotool search --onlyvisible --name "^Runbox \[r[0-9]+\]\$" 2>/dev/null)" ]]'
xdotool key Return
sleep 0.8
xdotool type --delay 8 "bob"; xdotool key Return
wait_rc
check "request: exit code comes back (0)" '[[ "$RC" == 0 ]]'
check "request: output comes back" 'grep -qx "req-out" "$REQ_OUT" && grep -qx "hi:bob" "$REQ_OUT"'
check "request: output starts with the command line" 'head -1 "$REQ_OUT" | grep -qF "$ echo req-out"'
sleep 0.5
check "request: the window closes by itself once the caller has the result (exit 0)" '[[ "$(window_count)" == 0 ]]'

request_bg "echo four-out; exit 4"; xdotool key Return; wait_rc
sleep 0.5
check "request: command's own exit code (4)" '[[ "$RC" == 4 ]]'
check "request: a non-zero exit sends the output too" 'grep -qx "four-out" "$REQ_OUT" && head -1 "$REQ_OUT" | grep -qF "$ echo four-out; exit 4"'
check "request: a non-zero exit closes the window by itself too" '[[ "$(window_count)" == 0 ]]'

request_bg "read -s -p 'Password: ' p; echo; echo len:\${#p}"
xdotool key Return; sleep 0.8
xdotool type --delay 8 "hunter2"; xdotool key Return; wait_rc
check "request: hidden password prompt works" '[[ "$RC" == 0 ]] && grep -qx "len:7" "$REQ_OUT"'
check "request: password never reaches the caller" '! grep -qF hunter2 "$REQ_OUT" "$REQ_ERR"'

request_bg "seq 1 3000"; xdotool key Return; wait_rc 100
check "request: long output includes scrollback (3000 lines)" \
    '[[ "$RC" == 0 ]] && grep -qx 1 "$REQ_OUT" && grep -qx 3000 "$REQ_OUT" && [[ "$(grep -cxE "[0-9]+" "$REQ_OUT")" == 3000 ]]'

request_bg "sleep 30"; xdotool key Return; sleep 0.8; xdotool key ctrl+c; wait_rc
sleep 0.5
check "request: Ctrl+C gives 130" '[[ "$RC" == 130 ]]'
check "request: a killed command's window closes by itself" '[[ "$(window_count)" == 0 ]]'

# Nothing runs without Enter: decline with Esc.
request_bg "touch $WORK/must-not-exist"
xdotool key Escape; wait_rc
check "request: Esc declines (125)" '[[ "$RC" == 125 ]] && grep -q declined "$REQ_ERR"'
check "request: declined command did not run" '[[ ! -e "$WORK/must-not-exist" ]]'
check "request: Esc closed the window" '[[ "$(window_count)" == 0 ]]'

# The Exit button declines a request the same way Esc does.
request_bg "touch $WORK/exit-must-not-exist"
WID=$(xdotool search --onlyvisible --name '^Runbox \[' 2>/dev/null | head -1)
click_exit; wait_rc
check "request: Exit click declines (125)" '[[ "$RC" == 125 ]] && grep -q declined "$REQ_ERR"'
check "request: command declined with Exit did not run" '[[ ! -e "$WORK/exit-must-not-exist" ]]'
check "request: Exit closed the window" '[[ "$(window_count)" == 0 ]]'

# A long prefilled request runs exactly as handed over, wrapping or not.
REQ_PAYLOAD=$(printf 'r%.0s' $(seq 1 120))" with spaces $(printf 'z%.0s' $(seq 1 120))"
request_bg "printf '%s' '$REQ_PAYLOAD' > $WORK/req-wrap.out"
xdotool key Return; wait_rc
check "request: a long prefilled command runs byte for byte" '[[ "$RC" == 0 ]] && cmp -s <(printf "%s" "$REQ_PAYLOAD") "$WORK/req-wrap.out"'

# Closing mid-run answers the caller instead of leaving it hanging.
request_bg "sleep 31.3"; xdotool key Return; sleep 0.8
xdotool key ctrl+w; sleep 0.3; xdotool key ctrl+w; wait_rc
check "request: Ctrl+W twice mid-run answers 125" '[[ "$RC" == 125 ]] && grep -q "closed before" "$REQ_ERR"'
check "request: and the command was killed" '! pgrep -f "sleep 31.3" >/dev/null'

# ---------------------------------------------------------------------------
# Several requests at once. Each gets its own window and its own
# answer. Keys go to one window by name: "Runbox [id]".
declare -A R_PID R_RC
# req_start NAME ARGS...: a request in the background. Its stdout and stderr go
# to $WORK/NAME.out and $WORK/NAME.err.
req_start() {
    local name=$1; shift
    RUNBOX_DUMP="$DUMP" SHELL=/bin/bash "$BIN" "$@" >"$WORK/$name.out" 2>"$WORK/$name.err" &
    R_PID[$name]=$!
}
win_of()    { xdotool search --onlyvisible --name "^Runbox \[$1\]\$" 2>/dev/null | head -1; }
wait_win()  { for _ in $(seq 250); do [[ -n "$(win_of "$1")" ]] && return 0; sleep 0.02; done; return 1; }
req_alive() { kill -0 "${R_PID[$1]}" 2>/dev/null; }
# key_in ID KEY: press KEY in the window for request ID.
key_in() {
    local w; w=$(win_of "$1")
    [[ -n "$w" ]] || return 1
    xdotool windowactivate --sync "$w" 2>/dev/null; sleep 0.3
    xdotool key "$2"
}
# req_wait NAME [tenths]: wait for a request to exit; R_RC[NAME] is its code (999 = still waiting).
req_wait() {
    local name=$1 limit=${2:-80}
    R_RC[$name]=999
    for _ in $(seq "$limit"); do
        if ! req_alive "$name"; then wait "${R_PID[$name]}"; R_RC[$name]=$?; return; fi
        sleep 0.1
    done
}
all_waiting() {
    local file=$1 id; shift
    for id in "$@"; do grep -qP "^$id\twaiting\t" "$file" || return 1; done
}
win_pos() { eval "$(xdotool getwindowgeometry --shell "$1")"; echo "$X $Y"; }
# One field of the one-line JSON a --json caller printed.
json_has() { grep -qF -- "$2" "$WORK/$1.out"; }

# ---------------------------------------------------------------------------
# Focus. A request window must not take focus from what the person is typing
# in. xev stands in for that other app: a big window under where requests open,
# logging every key it gets. A key that went to runbox instead would be missing
# from xev's log and would show up in the request's command.
xdotool mousemove 0 0
xev -geometry 1500x900+20+20 >"$WORK/xev.log" 2>&1 &
XEV_PID=$!
XEV_WID=""
for _ in $(seq 300); do
    XEV_WID=$(xdotool search --onlyvisible --name '^Event Tester$' 2>/dev/null | head -1)
    [[ -n "$XEV_WID" ]] && break
    sleep 0.02
done
xev_keys() { grep -c '^KeyPress event' "$WORK/xev.log"; }
focus_xev() { xdotool windowactivate --sync "$XEV_WID" 2>/dev/null; sleep 0.4; }
active_is() { [[ "$(xdotool getactivewindow 2>/dev/null)" == "$1" ]]; }
# True when window $1 is stacked above window $2 (_NET_CLIENT_LIST_STACKING is bottom to top).
stacked_above() {
    local list hi lo i=0 pos_hi=-1 pos_lo=-1
    hi=$(printf '0x%x' "$1"); lo=$(printf '0x%x' "$2")
    list=$(xprop -root _NET_CLIENT_LIST_STACKING | sed 's/.*# //; s/,//g')
    for w in $list; do
        [[ $((w)) == $((hi)) ]] && pos_hi=$i
        [[ $((w)) == $((lo)) ]] && pos_lo=$i
        i=$((i + 1))
    done
    (( pos_hi > pos_lo && pos_lo >= 0 ))
}
wm_state() { xprop -id "$1" _NET_WM_STATE 2>/dev/null; }
# 40 keys at 50 ms apart: two seconds of steady typing.
TYPED=$(printf 'qwertyuiop%.0s' 1 2 3 4)

check "focus: the other app (xev) is up and has focus" '[[ -n "$XEV_WID" ]] && focus_xev && active_is "$XEV_WID"'
K0=$(xev_keys)
xdotool type --delay 50 "$TYPED" &
TYPER=$!
sleep 0.4
req_start f1 --id f1 --request "echo focus-one"
wait_win f1
wait "$TYPER"
sleep 0.5
F1=$(win_of f1)
echo "      xev got $(( $(xev_keys) - K0 )) of ${#TYPED} keys; active=$(xdotool getactivewindow 2>/dev/null) xev=$XEV_WID f1=$F1"
echo "      f1 _NET_WM_STATE: $(wm_state "$F1" | sed 's/.*= //')"
check "focus: a request window opened while typing" '[[ -n "$F1" ]]'
check "focus: the app being typed in kept focus" 'active_is "$XEV_WID"'
check "focus: every typed key reached that app, none went to runbox" '(( $(xev_keys) - K0 == ${#TYPED} ))'
check "focus: the request window opened on top of it" 'stacked_above "$F1" "$XEV_WID"'
check "focus: the request window asks for attention" 'wm_state "$F1" | grep -q _NET_WM_STATE_DEMANDS_ATTENTION'
check "focus: the request is still waiting, untouched" 'req_alive f1 && "$BIN" --list | grep -qP "^f1\twaiting\t\d+s\techo focus-one$"'
# The person clicks the command box, then Enter runs the command as handed over.
WID=$F1
click_at 200 22
sleep 0.4
check "focus: a click gives the request window focus" 'active_is "$F1"'
check "focus: once clicked, it's an ordinary window (no longer kept above)" '! wm_state "$F1" | grep -q _NET_WM_STATE_ABOVE'
xdotool key Return
req_wait f1
sleep 0.5
check "focus: after the click, Enter runs it and the caller gets 0" '[[ "${R_RC[f1]}" == 0 ]]'
check "focus: the command ran exactly as handed over (no stray keys)" \
    '[[ "$(head -1 "$WORK/f1.out")" == "\$ echo focus-one" ]] && grep -qx "focus-one" "$WORK/f1.out"'
check "focus: the window closed by itself" '[[ "$(window_count)" == 0 ]]'

# Edge: two requests pop up, one after the other, while typing goes on.
focus_xev
K0=$(xev_keys)
xdotool type --delay 50 "$TYPED" &
TYPER=$!
sleep 0.3
req_start f2 --id f2 --request "echo focus-two"
sleep 0.5
req_start f3 --id f3 --request "echo focus-three; exit 3"
wait_win f2; wait_win f3
wait "$TYPER"
sleep 0.5
echo "      xev got $(( $(xev_keys) - K0 )) of ${#TYPED} keys with two requests popping up"
check "focus x2: both request windows opened" '[[ -n "$(win_of f2)" && -n "$(win_of f3)" ]]'
check "focus x2: the app being typed in kept focus" 'active_is "$XEV_WID"'
check "focus x2: every typed key reached that app" '(( $(xev_keys) - K0 == ${#TYPED} ))'
check "focus x2: both opened on top of it" 'stacked_above "$(win_of f2)" "$XEV_WID" && stacked_above "$(win_of f3)" "$XEV_WID"'
key_in f2 Return; key_in f3 Return
req_wait f2; req_wait f3
sleep 0.5
check "focus x2: each runs as handed over (0 and 3)" \
    '[[ "${R_RC[f2]}" == 0 && "${R_RC[f3]}" == 3 ]] && [[ "$(head -1 "$WORK/f2.out")" == "\$ echo focus-two" && "$(head -1 "$WORK/f3.out")" == "\$ echo focus-three; exit 3" ]]'
check "focus x2: exit 3 still sends its output" 'grep -qx "focus-three" "$WORK/f3.out" && grep -q "exit 3" "$WORK/f3.err"'
check "focus x2: both windows closed by themselves" '[[ "$(window_count)" == 0 ]]'
kill "$XEV_PID" 2>/dev/null; wait "$XEV_PID" 2>/dev/null

# Park the pointer in a corner so no tooltip pops up over a window.
xdotool mousemove 0 0
check "multi: nothing open before the multi-request tests" '[[ "$(window_count)" == 0 ]]'
# Started together, both from cold: they race to start the window process.
req_start job-a --id job-a --request "sleep 2.5; echo out-a"
req_start job-b --id job-b --json --output-file "$WORK/b-full.txt" --request "sleep 2.5; echo out-b; exit 3"
wait_win job-a; wait_win job-b; sleep 0.4
check "multi: two requests open two windows" '[[ "$(window_count)" == 2 ]]'
check "multi: --id shows in each window title" '[[ -n "$(win_of job-a)" && -n "$(win_of job-b)" ]]'
POS_A=$(win_pos "$(win_of job-a)"); POS_B=$(win_pos "$(win_of job-b)")
echo "      window positions: job-a=$POS_A job-b=$POS_B"
check "multi: the second window opens offset from the first" '[[ -n "$POS_A" && "$POS_A" != "$POS_B" ]]'
"$BIN" --list >"$WORK/list-wait.out" 2>&1
check "multi: --list shows both, waiting" \
    'grep -qP "^job-a\twaiting\t\d+s\tsleep 2.5; echo out-a$" "$WORK/list-wait.out" && grep -qP "^job-b\twaiting\t" "$WORK/list-wait.out"'
check "multi: nothing has run before Enter" 'req_alive job-a && req_alive job-b && ! grep -q out- "$WORK/job-a.out" "$WORK/job-b.out"'
key_in job-a Return; key_in job-b Return
sleep 0.6
"$BIN" --list >"$WORK/list-run.out" 2>&1
check "multi: both commands run at the same time (--list: both running)" \
    'grep -qP "^job-a\trunning\t" "$WORK/list-run.out" && grep -qP "^job-b\trunning\t" "$WORK/list-run.out"'
req_wait job-a; req_wait job-b
check "multi: each caller gets its own exit code (0 and 3)" '[[ "${R_RC[job-a]}" == 0 && "${R_RC[job-b]}" == 3 ]]'
check "multi: job-a gets only its own output" 'grep -qx "out-a" "$WORK/job-a.out" && ! grep -q "out-b" "$WORK/job-a.out"'
check "multi: job-b gets only its own output" 'json_has job-b "out-b" && ! json_has job-b "out-a"'
check "multi: --json prints one line" '[[ "$(wc -l <"$WORK/job-b.out")" == 1 ]]'
check "multi: --json has id, command, exit_code and status" \
    'json_has job-b "{\"id\":\"job-b\",\"command\":\"sleep 2.5; echo out-b; exit 3\",\"exit_code\":3,\"status\":\"ran\",\"started\":"'
check "multi: --json has started, ended and output" \
    'grep -qP "\"started\":\d{10},\"ended\":\d{10},\"output\":\"\\\$ sleep 2.5; echo out-b; exit 3\\\\nout-b\\\\n\"}$" "$WORK/job-b.out"'
check "multi: --output-file holds the output" 'grep -qx "out-b" "$WORK/b-full.txt" && head -1 "$WORK/b-full.txt" | grep -qF "$ sleep 2.5"'
check "multi: --output-file is mode 600" '[[ "$(stat -c %a "$WORK/b-full.txt")" == 600 ]]'
"$BIN" --list >"$WORK/list-done.out" 2>&1
check "multi: both windows closed themselves once answered (nothing listed)" \
    '[[ "$(window_count)" == 0 ]] && ! grep -qP "^job-[ab]\t" "$WORK/list-done.out"'

# The cap. Four open, then a fifth is refused.
req_start w1 --id w1 --json --request "sleep 30.7"
wait_win w1
req_start w2 --id w2 --json --request "touch $WORK/w2-must-not-exist"
wait_win w2
req_start w3 --id w3 --request "sleep 2.5; echo w3-done"
wait_win w3
req_start w4 --id w4 --request "touch $WORK/w4-must-not-exist"
wait_win w4; sleep 0.4
echo "      open windows: $(xdotool search --onlyvisible --name '^Runbox' getwindowname %@ 2>/dev/null | tr '\n' ' ')"
check "cap: four open requests, four windows" \
    '[[ "$(window_count)" == 4 && -z "$(win_of job-a)" && -z "$(win_of job-b)" ]]'
timeout 10 "$BIN" --request "touch $WORK/over-must-not-exist" --id over >"$WORK/over.out" 2>"$WORK/over.err"
OVER_RC=$?
echo "      over the cap: rc=$OVER_RC stderr: $(cat "$WORK/over.err")"
check "cap: a fifth request exits 75" '[[ "$OVER_RC" == 75 ]]'
check "cap: with a clear message" 'grep -q "^runbox: busy: 4 requests already open" "$WORK/over.err"'
check "cap: no fifth window opened" '[[ "$(window_count)" == 4 && -z "$(win_of over)" ]]'
timeout 10 "$BIN" --request "true" --id w3 >/dev/null 2>"$WORK/dup.err"
DUP_RC=$?
check "cap: an id that's still open is refused (75)" '[[ "$DUP_RC" == 75 ]] && grep -q "id in use: w3" "$WORK/dup.err"'
"$BIN" --list >"$WORK/list-cap.out" 2>&1
check "--list shows every open request" \
    '[[ "$(wc -l <"$WORK/list-cap.out")" == 4 ]] && all_waiting "$WORK/list-cap.out" w1 w2 w3 w4'

# Declining one window leaves the others alone, even one that's running.
key_in w3 Return; sleep 0.6
key_in w4 Escape
req_wait w4 30
check "decline: Esc in w4 answers w4 with 125" '[[ "${R_RC[w4]}" == 125 ]] && grep -q declined "$WORK/w4.err"'
check "decline: the declined command did not run" '[[ ! -e "$WORK/w4-must-not-exist" ]]'
check "decline: only that window closed (3 left)" '[[ "$(window_count)" == 3 && -z "$(win_of w4)" ]]'
check "decline: the running request in w3 keeps running" 'req_alive w3 && pgrep -f "sleep 2.5; echo w3-done" >/dev/null'
check "decline: the waiting requests are still waiting" 'req_alive w1 && req_alive w2'
req_wait w3
check "decline: w3 still finishes with its own code and output" '[[ "${R_RC[w3]}" == 0 ]] && grep -qx "w3-done" "$WORK/w3.out"'

# --json for a declined request and for a killed command.
key_in w2 Escape; req_wait w2 30
check "json: a declined request reports status declined (125)" \
    '[[ "${R_RC[w2]}" == 125 ]] && json_has w2 "\"id\":\"w2\"" && json_has w2 "\"exit_code\":125,\"status\":\"declined\"" && json_has w2 "\"output\":\"\"}"'
check "json: the declined command did not run" '[[ ! -e "$WORK/w2-must-not-exist" ]]'
key_in w1 Return; sleep 0.8
key_in w1 ctrl+c; req_wait w1 30
check "json: a killed command reports status killed (130)" \
    '[[ "${R_RC[w1]}" == 130 ]] && json_has w1 "\"exit_code\":130,\"status\":\"killed\"" && json_has w1 "\"output\":\"\$ sleep 30.7"'

# Very long output through --json and --output-file.
req_start big --id big --json --output-file "$WORK/big.txt" --request "seq 1 3000"
wait_win big; sleep 0.3
key_in big Return; req_wait big 100
check "json: 3000 lines of output arrive whole" \
    '[[ "${R_RC[big]}" == 0 && "$(grep -cxE "[0-9]+" "$WORK/big.txt")" == 3000 ]] && json_has big "\\n2999\\n3000\\n\"}"'

# Closing mid-run: the caller hears "killed" and gets what ran so far.
req_start cut --id cut --json --request "echo cut-start; sleep 31.1"
wait_win cut; sleep 0.3
key_in cut Return; sleep 0.8
key_in cut ctrl+w; sleep 0.3; xdotool key ctrl+w; req_wait cut 30
check "json: closing mid-run reports killed (125) with the output so far" \
    '[[ "${R_RC[cut]}" == 125 ]] && json_has cut "\"status\":\"killed\"" && json_has cut "cut-start"'
check "json: and the command was killed" '! pgrep -f "sleep 31.1" >/dev/null'

for id in $(xdotool search --onlyvisible --name '^Runbox \[' getwindowname %@ 2>/dev/null | sed -n 's/^Runbox \[\(.*\)\]$/\1/p'); do
    key_in "$id" Escape; sleep 0.3
done
sleep 0.8
check "multi: every request window closed" '[[ "$(window_count)" == 0 ]]'

# ---------------------------------------------------------------------------
# Launch the way the menu does: through the INSTALLED .desktop file, with a PATH
# that doesn't include ~/.local/bin.
# The window process that owns the request socket stays up with no window open,
# so other accounts can still reach it (the hub holds itself). Prove it's exactly
# that one process and that it still answers, then stop it. Otherwise the launch
# below would open its window in that process, not the installed binary.
sleep 1
HUB_PIDS=$(live_runbox)
echo "      test runbox processes with no window open: $(echo $HUB_PIDS)"
check "with every window gone, only the request hub is left, still listening" \
    '[[ "$(echo "$HUB_PIDS" | grep -c .)" == 1 && -S "$RUNBOX_SOCKET" ]] && "$BIN" --list | grep -qx "no open requests"'
[[ -n "$HUB_PIDS" ]] && kill $HUB_PIDS 2>/dev/null
for _ in $(seq 150); do [[ -z "$(live_runbox)" ]] && break; sleep 0.1; done
check "no runbox process left once the hub is stopped" '[[ -z "$(live_runbox)" ]]'
check "no window before the .desktop launch" '[[ "$(window_count)" == 0 ]]'
env PATH=/usr/bin:/bin gio launch "$INSTALLED_DESKTOP" >"$WORK/gio.log" 2>&1
GIO_RC=$?
WID=""
for _ in $(seq 500); do
    WID=$(xdotool search --onlyvisible --name '^Runbox$' 2>/dev/null | head -1)
    [[ -n "$WID" ]] && break
    sleep 0.01
done
sleep 0.3
DESKTOP_PID=$(window_pid)
check "gio launch of the installed .desktop opens a runbox window" '[[ "$GIO_RC" == 0 && -n "$WID" ]]'
check ".desktop launch runs the installed binary" \
    '[[ -n "$DESKTOP_PID" && "$(readlink "/proc/$DESKTOP_PID/exe")" == "$TEST_HOME/.local/bin/runbox" ]]'
check ".desktop-launched window carries the icon (_NET_WM_ICON)" \
    '[[ -n "$WID" && "$(xprop -id "$WID" _NET_WM_ICON 2>/dev/null)" == *"Icon ("* ]]'
[[ -n "$WID" ]] && xdotool windowactivate --sync "$WID" key Escape 2>/dev/null
sleep 0.8
check ".desktop-launched window closes on Esc" '[[ "$(window_count)" == 0 ]]'
[[ -n "$DESKTOP_PID" ]] && kill "$DESKTOP_PID" 2>/dev/null

kill "$MUFFIN" 2>/dev/null
app_alive && kill "$APP_PID"
echo "----"
echo "$PASS passed, $FAIL failed"
(( FAIL == 0 ))
