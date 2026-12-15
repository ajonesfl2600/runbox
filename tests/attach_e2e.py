#!/usr/bin/env python3
"""End-to-end test for `runbox --attach`.

    tests/attach_e2e.py [path/to/runbox]      (default: target/release/runbox)

Everything is private: its own Xvfb display, its own session bus at
$XDG_RUNTIME_DIR/bus and its own runtime dir and home, so it never touches the
desktop you're logged into or a runbox that's already running there. The attach
side runs WITHOUT DBUS_SESSION_BUS_ADDRESS (like an ssh login) and in a pty (like
a phone's ssh app).

Exit 0 = all checks passed, 1 = a check failed (or there's no binary),
77 = SKIPPED because a tool is missing (that is NOT a pass).
"""
import json
import os
import pty
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import time

TOOLS = ("Xvfb", "dbus-daemon", "script")

results = []


def check(name, ok, detail=""):
    results.append(bool(ok))
    print(("PASS  " if ok else "FAIL  ") + name + (f"  [{detail}]" if detail and not ok else ""), flush=True)


def wait_for(cond, timeout, step=0.1):
    end = time.time() + timeout
    while time.time() < end:
        if cond():
            return True
        time.sleep(step)
    return cond()


def start_xvfb(work):
    """Start Xvfb on a free display. -displayfd makes it pick one and tell us."""
    r, w = os.pipe()
    log = open(os.path.join(work, "xvfb.log"), "wb")
    proc = subprocess.Popen(
        ["Xvfb", "-displayfd", str(w), "-screen", "0", "1280x800x24", "-nolisten", "tcp"],
        stdout=log, stderr=log, pass_fds=(w,),
    )
    os.close(w)
    got = b""
    end = time.time() + 15
    while time.time() < end and not got.endswith(b"\n"):
        ready, _, _ = select.select([r], [], [], 0.5)
        if ready:
            chunk = os.read(r, 64)
            if not chunk:
                break
            got += chunk
    os.close(r)
    if not got.strip().isdigit():
        proc.kill()
        proc.wait()
        raise RuntimeError("Xvfb didn't start (see xvfb.log)")
    return proc, ":" + got.strip().decode()


def start_bus(run):
    sock = os.path.join(run, "bus")
    proc = subprocess.Popen(
        ["dbus-daemon", "--session", "--nofork", "--nopidfile", f"--address=unix:path={sock}"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    if not wait_for(lambda: os.path.exists(sock), 10):
        proc.kill()
        proc.wait()
        raise RuntimeError("dbus-daemon didn't make its socket")
    return proc, f"unix:path={sock}"


def own_runbox_pids(binary, run):
    """runbox processes of this test only: same binary AND our private runtime dir.
    Never matches a runbox started anywhere else."""
    pids = []
    want = f"XDG_RUNTIME_DIR={run}".encode()
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        try:
            if os.readlink(f"/proc/{name}/exe") != binary:
                continue
            with open(f"/proc/{name}/environ", "rb") as f:
                if want in f.read().split(b"\0"):
                    pids.append(int(name))
        except OSError:
            continue
    return pids


def main():
    binary = os.path.realpath(sys.argv[1] if len(sys.argv) > 1 else "target/release/runbox")
    for tool in TOOLS:
        if shutil.which(tool) is None:
            print(f"SKIPPED: {tool} not installed")
            return 77
    if not os.access(binary, os.X_OK):
        print(f"FAIL: no binary at {binary} (cargo build --release first)")
        return 1

    scratch = os.environ.get("TMPDIR") or "/tmp"
    if not os.path.isdir(scratch):
        scratch = "/tmp"
    work = tempfile.mkdtemp(prefix="runbox-attach.", dir=scratch)
    procs = []
    run = os.path.join(work, "run")
    try:
        os.makedirs(run, mode=0o700)
        xvfb, display = start_xvfb(work)
        procs.append(xvfb)
        bus_proc, bus = start_bus(run)
        procs.append(bus_proc)
        env = dict(
            os.environ, XDG_RUNTIME_DIR=run, DISPLAY=display, DBUS_SESSION_BUS_ADDRESS=bus,
            HOME=work, GTK_A11Y="none", GDK_BACKEND="x11", GTK_USE_PORTAL="0", SHELL="/bin/bash",
            # Private shared socket too: without this, attach_call finds the REAL desktop
            # runbox's /run/runbox/hub.sock and talks to it instead of this test's window.
            RUNBOX_SOCKET=os.path.join(run, "hub.sock"),
        )
        env.pop("WAYLAND_DISPLAY", None)
        run_checks(binary, env)
    except Exception as e:  # a broken harness is a failure, never a pass
        check("the test harness ran", False, f"{type(e).__name__}: {e}")
    finally:
        for pid in own_runbox_pids(binary, run):
            try:
                os.kill(pid, signal.SIGTERM)
            except OSError:
                pass
        for p in reversed(procs):
            p.terminate()
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait()
        shutil.rmtree(work, ignore_errors=True)

    passed, failed = results.count(True), results.count(False)
    print(f"attach e2e: {passed} passed, {failed} failed")
    return 0 if results and failed == 0 else 1


def run_checks(binary, env):
    # The attach side: an ssh login has no session bus address.
    aenv = {k: v for k, v in env.items() if k != "DBUS_SESSION_BUS_ADDRESS"}

    def request(cmd, rid):
        return subprocess.Popen(
            [binary, "--request", cmd, "--id", rid, "--json"], env=env,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )

    def listing():
        return subprocess.run([binary, "--list"], env=env, capture_output=True, text=True, timeout=15).stdout.strip()

    def wait_listed(rid, state="waiting", timeout=15):
        return wait_for(lambda: any(
            line.split("\t")[:2] == [rid, state] for line in listing().splitlines()), timeout, 0.3)

    def result_of(proc, timeout=30):
        out, err = proc.communicate(timeout=timeout)
        res = json.loads(out) if out.strip().startswith("{") else {}
        return out, err, res

    def attach(steps, extra=()):
        """Run `runbox --attach` in a pty; steps = [(wait_for_text, send)]."""
        pid, fd = pty.fork()
        if pid == 0:
            try:
                os.execve(binary, [binary, "--attach", *extra], aenv)
            finally:
                os._exit(127)
        seen = b""

        def read_until(text, timeout=15):
            nonlocal seen
            end = time.time() + timeout
            while time.time() < end:
                r, _, _ = select.select([fd], [], [], 0.2)
                if r:
                    try:
                        chunk = os.read(fd, 4096)
                    except OSError:
                        return False
                    if not chunk:
                        return False
                    seen += chunk
                    if text.encode() in seen:
                        return True
            return False

        for want, send in steps:
            if not read_until(want):
                break
            if send is not None:
                os.write(fd, send.encode())
        end = time.time() + 20
        while time.time() < end:
            r, _, _ = select.select([fd], [], [], 0.2)
            if r:
                try:
                    chunk = os.read(fd, 4096)
                    if not chunk:
                        break
                    seen += chunk
                except OSError:
                    break
        try:
            done, status = os.waitpid(pid, os.WNOHANG)
            if done == 0:  # still hanging after 20 s: that's a failure, don't wait forever
                os.kill(pid, signal.SIGKILL)
                _, status = os.waitpid(pid, 0)
        finally:
            os.close(fd)
        return seen.decode(errors="replace"), os.waitstatus_to_exitcode(status)

    # 0. edge: no window process at all on this bus yet
    seen, code = attach([])
    # (and it mustn't start one: --list right after still finds nothing open)
    left = listing()
    check("with no window process running it says nothing is waiting and exits 0",
          code == 0 and "No requests are waiting." in seen and left == "no open requests",
          f"code={code} list={left!r} {seen[-160:]!r}")

    # 1. use: a prompting command answered from the "phone"
    r1 = request('stty -echo; printf "pw: "; read x; stty echo; echo; echo got ${#x}; exit 3', "pw-test")
    check("the request is waiting", wait_listed("pw-test"), listing())
    seen, code = attach([("Pick a number", "1\n"), ("Enter runs it", "\n"), ("\npw: ", "hunter2\n")])
    check("attach listed it, ran it, and exited with the command's code (3)", code == 3, f"code={code}")
    i = seen.find("hunter2")
    check("the secret wasn't echoed in the attach terminal", i < 0, repr(seen[max(0, i - 160):i + 20]))
    out, err, res = result_of(r1)
    check("the --request caller got exit 3", r1.returncode == 3, f"rc={r1.returncode} err={err.strip()[:200]}")
    check("its JSON says ran, with the output",
          res.get("status") == "ran" and "got 7" in res.get("output", ""), str(res)[:300])
    check("the secret is nowhere in the caller's result", "hunter2" not in out)
    check("the window closed: nothing left open",
          wait_for(lambda: listing() in ("", "no open requests"), 10, 0.3), listing())

    # 2. negative: decline
    r2 = request("echo should-not-run", "decl")
    wait_listed("decl")
    seen, code = attach([("Pick a number", "decl\n"), ("Enter runs it", "n\n")])
    out, err, res = result_of(r2)
    check("n declines: caller gets 125 and status declined",
          r2.returncode == 125 and res.get("status") == "declined", f"rc={r2.returncode} {str(res)[:200]}")
    check("the declined command never ran", "should-not-run" not in res.get("output", "should-not-run"),
          res.get("output", "")[:100])

    # 3. edge: the window process is up, but nothing is waiting
    seen, code = attach([])
    check("with nothing waiting it says so and exits 0",
          code == 0 and "No requests are waiting." in seen, f"code={code} {seen[-120:]!r}")

    # 4. edge: --attach ID goes straight to the confirm, and a claimed request
    #    can't be claimed twice
    r4 = request("sleep 6; echo slow-done", "twice")
    wait_listed("twice")
    pid, fd = pty.fork()
    if pid == 0:
        try:
            os.execve(binary, [binary, "--attach", "twice"], aenv)
        finally:
            os._exit(127)
    try:
        time.sleep(2)
        os.write(fd, b"\n")  # confirm: runs, sleeping 6 s
        time.sleep(1.5)
        second = subprocess.run([binary, "--attach-claim", "twice", "999999"], env=env,
                                capture_output=True, text=True, timeout=15)
        check("a request already taken can't be claimed again",
              second.returncode != 0 and "isn't waiting" in second.stderr, second.stderr.strip())
        # 5. negative: the ssh session drops mid-run -> killed, caller doesn't hang
        os.kill(pid, signal.SIGKILL)
        try:
            os.waitpid(pid, 0)
        except ChildProcessError:
            pass
    finally:
        os.close(fd)
    name = "a dropped attach session ends the request as killed, within seconds"
    try:
        out, err, res = result_of(r4, timeout=20)
        check(name, res.get("status") == "killed", f"rc={r4.returncode} {str(res)[:200]} {err.strip()[:200]}")
    except subprocess.TimeoutExpired:
        r4.kill()
        r4.communicate()
        check(name, False, "caller hung")

    # 6. runbox#18: --command-file runs the EDITED command, and the result records it
    #    exactly as an edited desktop run does.
    fd_ed, edited_path = tempfile.mkstemp(prefix="runbox-edited.", dir=scratch_dir())
    with os.fdopen(fd_ed, "w") as f:
        f.write("echo edited-ran\n")
    r6 = request("echo original-should-not-run", "edit-test")
    wait_listed("edit-test")
    seen, code = attach([("Enter runs it", "\n")],
                        extra=("edit-test", "--command-file", edited_path))
    out, err, res = result_of(r6)
    check("--command-file: the confirm shows the edited command", "echo edited-ran" in seen,
          seen[-160:])
    check("--command-file: attach exits with the edited command's code (0)", code == 0,
          f"code={code}")
    check("--command-file: the edited command ran, not the original",
          "edited-ran" in res.get("output", "")
          and "original-should-not-run" not in res.get("output", ""), str(res)[:200])
    check("--command-file: the result records the edited command",
          res.get("command") == "echo edited-ran", str(res)[:200])
    os.remove(edited_path)


def scratch_dir():
    d = os.environ.get("TMPDIR") or "/tmp"
    return d if os.path.isdir(d) else "/tmp"


if __name__ == "__main__":
    sys.exit(main())
