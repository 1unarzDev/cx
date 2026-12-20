#!/usr/bin/env python3
"""Replacing handoffs (`--replace`): every viewer of the old session lands on the
successor, and the old session runs on until it ends itself (`cx exit`). In
tests/isolate.sh with a private HOME, state and tmux dir; only the fixture's own tmux
server is touched, and it is killed at the end.

  python tests/succession_pty.py [path/to/cx] [--ssh [--helper OLD_CX | --legacy-id]]   (needs pyte)

Local: session A (`orch`) gets three viewers, the viewer's TUI (its tile's key),
`cx attach A --no-ui` and `cx attach A --observe`; `cx shell --detach --replace` runs
inside A. They must all be on the successor B within 2 s of A's detach, A still running and marked, B named
`orch` with generation 2. A later detach from B stays on B; attaching A on purpose and
detaching returns without a bounce. `cx exit` is refused outside a session and in one
that has not handed off, and ends A (only A) inside it.

--ssh: device `fixture`, a loopback sshd whose helper (this cx, or --helper OLD_CX) runs
with the same HOME, enrolled under this machine's own id (what `--replace` names it by).
--ssh --legacy-id: enrolled under an older id (its name) while it answers as another
machine, so the successor's device id names no enrolled device: viewers still follow.
The TUI and `cx attach` reach A through it, and the successor starts there (`-d fixture`):
the follow goes over SSH. With an old helper `--replace -d fixture` must be refused
before anything starts, and the viewers stay on A.
"""
import contextlib, json, os, re, pathlib, shutil, socket, subprocess, sys, tempfile, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import isolation  # noqa: E402

isolation.isolate()
import pty_lib  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parent.parent
ARGS = sys.argv[1:]
SSH = '--ssh' in ARGS
LEGACY_ID = '--legacy-id' in ARGS
HELPER = ARGS[ARGS.index('--helper') + 1] if '--helper' in ARGS else None
POS = [a for i, a in enumerate(ARGS) if not a.startswith('--') and (i == 0 or ARGS[i - 1] != '--helper')]
CX = pathlib.Path(POS[0] if POS else ROOT / 'target/debug/cx').resolve()
HELPER = str(pathlib.Path(HELPER).resolve()) if HELPER else str(CX)
OLD = HELPER != str(CX)
tmp = pathlib.Path(tempfile.mkdtemp(prefix='cx-su-', dir='/tmp'))  # short: sun_path
home, proj = tmp / 'home', tmp / 'home/proj'
for d in (home, proj, tmp / 'tmux'):
    d.mkdir(parents=True, exist_ok=True)
env = dict(os.environ, HOME=str(home), XDG_STATE_HOME=str(home / '.local/state'),
           XDG_CONFIG_HOME=str(home / '.config'), XDG_CACHE_HOME=str(home / '.cache'),
           TMUX_TMPDIR=str(tmp / 'tmux'), SHELL='/bin/sh', TERM='xterm-256color',
           HISTFILE='/dev/null', CX_THEME='dark')
for key in ('TMUX', 'TMUX_PANE', 'NO_COLOR', 'CX_ASCII', 'SSH_AUTH_SOCK', 'SSH_AGENT_PID'):
    env.pop(key, None)
# A `claude` that never gets ready (no prompt, no output): the not-ready successor case.
agents = tmp / 'agents'
agents.mkdir()
(agents / 'claude').write_text('#!/bin/sh\n[ "$1" = --version ] && { echo 2.0.0; exit 0; }\nexec sleep 600\n')
(agents / 'claude').chmod(0o755)
env['PATH'] = f"{agents}{os.pathsep}{env.get('PATH', '/usr/bin:/bin')}"
SOCKET = home / '.local/state/cx/managed.sock'
failures = []
viewers = []


def check(name, ok, detail=''):
    print(('ok   ' if ok else 'FAIL ') + name + (f'  ({detail})' if detail and not ok else ''))
    if not ok:
        failures.append(name)


def cx(*args, timeout=120):
    return subprocess.run([str(CX), *args], env=env, cwd=proj, capture_output=True, text=True,
                          timeout=timeout)


def tm(*args):
    assert str(SOCKET).startswith(str(tmp)), 'only the fixture server'
    return subprocess.run(['tmux', '-S', str(SOCKET), *args], env=env, capture_output=True,
                          text=True, timeout=10).stdout


def sessions():
    r = cx('sessions')
    return json.loads(r.stdout) if r.returncode == 0 and r.stdout.strip() else []


def session(sid):
    return next((s for s in sessions() if s['id'] == sid), None)


def clients():
    """The session (by name) each attached terminal client shows; control clients aside."""
    out = tm('list-clients', '-F', '#{client_control_mode} #{client_session}')
    return [line.split()[1] for line in out.splitlines() if line.startswith('0 ')]


def pump():
    for v in viewers:
        data = v.read(0.01)
        if data:
            v.raw = getattr(v, 'raw', b'') + data


def until(cond, seconds=20, step=0.05):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        pump()
        if cond():
            return True
        time.sleep(step)
    return False


def inside(sid, command, out, via=None):
    """Run `command` in session `sid`'s own shell (as its agent would), stdout+stderr to `out`:
    typed through viewer `via` when given (tmux 3.8 drops `send-keys` from outside while a
    read-only client is attached), else with send-keys."""
    line = f'{command} > {out} 2>&1; echo DONE-$? >> {out}'
    if via:
        via.write(line.encode() + b'\r')
    else:
        tm('send-keys', '-t', f'={sid}:', '-l', line)
        tm('send-keys', '-t', f'={sid}:', 'Enter')
    until(lambda: out.exists() and 'DONE-' in out.read_text(), 60)
    return out.read_text() if out.exists() else ''


def start_viewers(a, device_args):
    """The TUI on A (its tile's key), `cx attach A` (through `device_args`) and an observer."""
    tui = pty_lib.Pty([str(CX)], env, proj, 160, 45)
    viewers.append(tui)
    check('the viewer lists A', until(lambda: 'orch' in tui.text(), 20), tui.text())
    until(lambda: 'idle' in tui.text(), 10)
    # A device screen shows each tile's key (`s  orch`); the hub attaches its selection.
    slot = next((m.group(1) for m in (re.search(r'▌\s+(\w)\s+orch\b', line)
                                      for line in tui.screen.display) if m), None)
    if slot:
        tui.write(slot.encode())
    else:
        tui.write(b'\t')
        until(lambda: '▌SESSIONS' in tui.text(), 5)
        tui.write(b'\r')
    check('the TUI attached A', until(lambda: clients().count(a) == 1, 15), str(clients()) + tui.text())
    plain = pty_lib.Pty([str(CX), 'attach', a, '--no-ui', *device_args], env, proj, 120, 40)
    viewers.append(plain)
    check('cx attach attached A', until(lambda: clients().count(a) == 2, 20), str(clients()) + plain.text())
    watcher = pty_lib.Pty([str(CX), 'attach', a, '--observe', '--no-ui'], env, proj, 100, 30)
    viewers.append(watcher)
    check('cx attach --observe attached A', until(lambda: clients().count(a) == 3, 20),
          str(clients()) + watcher.text())
    return tui, plain, watcher


def started(sid, seconds=10):
    return until(lambda: session(sid) is not None, seconds) and until(
        lambda: '$' in tm('capture-pane', '-p', '-t', f'={sid}:'), seconds)


def last_json(text):
    line = next((l for l in text.splitlines() if l.startswith('{')), '{}')
    return json.loads(line)


def solo_case(D):
    """No viewer at all: the hand-off still commits (tmux's detach-client fails then), and
    the first prompt is typed only once the old session is marked. A hand-off that fails
    stops the new session (by its id) before anything is typed into it."""
    solo = json.loads(cx('shell', '--detach', '-n', 'solo').stdout.splitlines()[0])['id']
    started(solo)
    said = inside(solo, f'CX_TEST_HANDOFF_FAIL=1 {CX} shell --detach --replace {" ".join(D)} '
                        "--prompt 'echo NEVER-$((1+1))'", tmp / 'fail.out')
    res = last_json(said)
    check('a failed hand-off reports it', res.get('moved') is False and res.get('stopped') is True
          and 'nothing handed off' in res.get('error', '') and 'was stopped' in res.get('error', ''), said)
    check('and stops the new session', res.get('id') and until(lambda: session(res['id']) is None, 10))
    check('and nothing was typed into it, nor marked', not any(
        'NEVER-2' in tm('capture-pane', '-p', '-t', f"={x['id']}:") for x in sessions())
          and not (session(solo) or {}).get('successor'))
    # A successor that never reports itself ready: stopped too, nothing handed off.
    said = inside(solo, f'CX_TEST_READY_SECS=3 {CX} claude --detach {proj} --replace {" ".join(D)} '
                        "--prompt 'hello'", tmp / 'notready.out')
    res = last_json(said)
    err = res.get('error', '')
    check('a successor that is never ready is reported', res.get('moved') is False
          and res.get('stopped') is True and 'nothing handed off' in err and 'did not report itself ready' in err
          and 'was stopped' in err and 'cx send' not in err, said)
    check('and stopped', res.get('id') and until(lambda: session(res['id']) is None, 10),
          str([(x['id'], x['name']) for x in sessions()]))
    check('and the old session is not marked', not (session(solo) or {}).get('successor'))
    said = inside(solo, f'{CX} shell --detach --replace {" ".join(D)} '
                        "--prompt 'echo PROMPTED-$((40+2))'", tmp / 'solo.out')
    res = last_json(said)
    check('with no viewers --replace still hands off', res.get('moved') is True and 'DONE-0' in said, said)
    check('and marks the old session', bool((session(solo) or {}).get('successor')))
    check('then types the first prompt', res.get('prompted') is True and until(
        lambda: 'PROMPTED-42' in tm('capture-pane', '-p', '-t', f"={res['id']}:"), 10))
    # Named (-n): any of the user's terminals may send to it; its successor is named too.
    check('the successor of a named worker is named', registry(res.get('id')).get('named') is True,
          str(registry(res.get('id'))))
    for sid, args in ((res.get('id'), D), (solo, [])):
        if sid:
            cx('kill', sid, '--yes', *args)
    # A session the user named, but not with -n (cx new --name, like a rename in cx): its
    # successor takes the name and is not named, so it stays owner-only.
    boss = json.loads(cx('new', '--directory', str(proj), '--name', 'boss').stdout)['id']
    started(boss)
    said = inside(boss, f'{CX} shell --detach --replace {" ".join(D)}', tmp / 'boss.out')
    res = last_json(said)
    rec = registry(res.get('id'))
    check('a successor takes a name given later', res.get('moved') is True and res.get('name') == 'boss', said)
    check('but is not named by it', rec and rec.get('named') is False, str(rec))
    for sid, args in ((res.get('id'), D), (boss, [])):
        if sid:
            cx('kill', sid, '--yes', *args)


def registry(sid):
    path = home / '.local/state/cx/agent-sessions.json'
    rows = json.loads(path.read_text()) if path.exists() else []
    return next((o for o in rows if o['id'] == sid), {})


def main():
    D = ['-d', 'fixture'] if SSH else []
    r = cx('shell', '--detach', '-n', 'orch')
    a = json.loads(r.stdout.splitlines()[0])['id']
    check('A starts', until(lambda: session(a) is not None))
    until(lambda: '$' in tm('capture-pane', '-p', '-t', f'={a}:'), 10)
    count = len(sessions())

    # Refused outside a cx session; nothing starts.
    r = cx('shell', '--detach', '--replace')
    check('--replace outside a cx session is refused', r.returncode != 0 and '$TMUX' in r.stdout,
          r.stdout + r.stderr)
    r = cx('exit')
    check('cx exit outside a cx session is refused', r.returncode != 0 and '$TMUX' in r.stderr,
          r.stderr)
    check('nothing started', len(sessions()) == count)

    if not OLD:
        solo_case(D)
        count = len(sessions())
    tui, plain, watcher = start_viewers(a, ['--device', 'fixture'] if SSH and not OLD else [])
    if OLD:
        said = inside(a, f'{CX} shell --detach --replace -d fixture', tmp / 'old.out', plain)
        check('an old helper refuses --replace', 'needs a newer cx' in said and 'DONE-1' in said, said)
        check('nothing started there', len(sessions()) == count, str(sessions()))
        check('the viewers stay on A', clients().count(a) == 3, str(clients()))
        check('A is not marked', not (session(a) or {}).get('successor'))
        return

    # A worker A started: after the hand-off its successor drives it, A no longer.
    said = inside(a, f'{CX} shell --detach -n w1', tmp / 'w1.out', plain)
    check('A starts a worker', 'DONE-0' in said, said)
    out = tmp / 'replace.out'
    pump()
    for v in viewers:
        v.raw = b''
    # Typed at A's prompt through a viewer (see `inside`).
    plain.write(f'{CX} shell --detach --replace {" ".join(D)} > {out} 2>{tmp}/replace.err\r'.encode())
    check('the viewers leave A', until(lambda: a not in clients(), 60),
          str(clients()) + tm('capture-pane', '-p', '-t', f'={a}:'))
    detached = time.monotonic()
    check('the launch reports it', until(lambda: out.exists() and out.read_text().strip().endswith('}'), 10))
    res = json.loads(out.read_text().splitlines()[0]) if out.exists() and out.read_text().strip() else {}
    b = res.get('id')
    check('--replace prints the successor', b and res.get('replaces') == a and res.get('moved') is True,
          str(res))
    check('and says the old one keeps running', 'keeps running until it exits'
          in (tmp / 'replace.err').read_text(), (tmp / 'replace.err').read_text())
    on_b = until(lambda: clients().count(b) == 3, 2)
    took = time.monotonic() - detached
    check('all three viewers are on B within 2 s', on_b, f'{took:.1f}s {clients()}')
    print(f'     (viewers on the successor {took:.2f} s after leaving A)')
    # One tmux server: each viewer's terminal was switched onto B in place. The TUI never
    # left tmux (no alternate-screen exit, no cx frame: its tiles draw `▌`), and each shows
    # the banner for a moment.
    until(lambda: all('handed off' in v.text() for v in (tui, plain, watcher)), 3)
    raw = tui.raw.decode('utf-8', 'replace')
    check('the TUI viewer is switched in place, no cx screen between A and B',
          '\x1b[?1049l' not in raw and '▌' not in raw and '→ orch ² · ' not in raw, repr(raw[-400:]))
    check('each switched viewer shows the hand-off banner',
          all('handed off → orch ²' in v.text() for v in (tui, plain, watcher)),
          '\n---\n'.join(v.text() for v in (tui, plain, watcher)))
    readonly = tm('list-clients', '-t', f'={b}', '-F', '#{client_readonly}').split()
    watcher.write(b'echo RO-$((1+2))\r')
    time.sleep(1)
    check('the read-only viewer stays read-only', readonly.count('1') == 1
          and 'RO-3' not in tm('capture-pane', '-p', '-t', f'={b}:'), str(readonly))
    sa, sb = session(a), session(b)
    check('A keeps running, marked switched', sa is not None and sa.get('switched') is True, str(sa))
    key = lambda x: [x['terminal'], x['boot_id'], None]  # noqa: E731  (runtime_key)
    succ = (sa or {}).get('successor') or ''
    check('A names its successor by device and runtime key', sb and '/' in succ
          and json.loads(succ.split('/', 1)[1]) == key(sb), succ)
    check('B replaces exactly A', sb and sa and json.loads(sb.get('replaces') or 'null') == key(sa),
          str(sb))
    check('B has the name and generation 2', sb and sb['name'] == 'orch' and sb.get('generation') == 2,
          str(sb))

    # Something on B's screen, for the TUI's preview of B after it leaves.
    plain.write(b'echo B-MARK-$((5+5))\r')
    until(lambda: 'B-MARK-10' in tm('capture-pane', '-p', '-t', f'={b}:'), 5)
    # Ctrl+\ in the TUI, now on B: it lands on B's tile (its preview follows B), and
    # never bounces back onto A or B.
    tui.write(b'\x1c')
    check('Ctrl+\\ after the switch leaves B', until(lambda: clients().count(b) == 2, 10), str(clients()))
    check('and lands on B\'s tile', until(lambda: 'Left orch (handed off)' in tui.text(), 10), tui.text())
    check('whose preview shows B', until(lambda: 'B-MARK-10' in tui.text(), 10), tui.text())
    check('with no bounce', not until(lambda: clients().count(b) == 3 or a in clients(), 2), str(clients()))
    # A later detach of the others from B: it stays (the plain viewer leaves).
    tm('detach-client', '-s', f'={b}')
    check('a detach from B ends cx attach --no-ui', until(lambda: plain.proc.poll() is not None
                                                          and watcher.proc.poll() is not None, 10))
    check('and nothing re-attaches', not until(lambda: bool(clients()), 2), str(clients()))
    # Attaching the handed-off A on purpose (to watch it): a detach returns, no bounce.
    watch = pty_lib.Pty([str(CX), 'attach', a, '--no-ui'], env, proj, 120, 40)
    viewers.append(watch)
    check('A can still be attached', until(lambda: clients().count(a) == 1, 20), str(clients()))
    tm('detach-client', '-s', f'={a}')
    check('then returns without following', until(lambda: watch.proc.poll() is not None, 10)
          and b not in clients(), str(clients()))

    if not SSH:  # A successor on another device starts its own workers.
        check('--replace says how many workers passed', res.get('workers') == 1, str(res))
        said = inside(b, f'{CX} send w1 "echo FROM-B"', tmp / 'send-b.out')
        check("the successor drives A's worker", 'DONE-0' in said, said)
        # w1 is named (-n), so A may still send to it as any terminal may, but A no
        # longer owns it: what only its starter may do is refused.
        said = inside(a, f'{CX} handoff w1', tmp / 'send-a.out')
        check('A no longer owns it', 'DONE-1' in said and 'only that terminal may do this' in said, said)
    # Ending itself: refused where it has not handed off, A only where it has.
    said = inside(b, f'{CX} exit', tmp / 'exit-b.out')
    check('cx exit in a session that has not handed off is refused', 'has not' in said
          and 'DONE-1' in said, said)
    # $TMUX and $TMUX_PANE copied from A, from a process outside it: refused.
    pid, sid, pane = tm('display-message', '-p', '-t', f'={a}:', '#{pid} #{session_id} #{pane_id}').split()
    forged = dict(env, TMUX=f'{SOCKET},{pid},{sid[1:]}', TMUX_PANE=pane)
    r = subprocess.run([str(CX), 'exit'], env=forged, cwd=proj, capture_output=True, text=True,
                       timeout=60)
    check('cx exit from outside with A\'s $TMUX is refused', r.returncode != 0
          and 'does not run in its pane' in r.stderr, r.stderr)
    check('and A keeps running', not until(lambda: session(a) is None, 3))
    # A stop that never answers: cx exit gives up after 10 s and kills it, and A runs on.
    t0 = time.monotonic()
    said = inside(a, f'CX_TEST_EXIT_HANG=14 {CX} exit', tmp / 'exit-hang.out')
    took = time.monotonic() - t0
    check('cx exit gives up on a stop that does not answer', 'did not answer within 10 s' in said
          and 'DONE-1' in said and took < 14, f'{took:.0f}s {said}')
    check('and that stop never ends A', not until(lambda: session(a) is None, 6))
    # A stop that fails once `cx exit` has returned: A runs on, and the next cx exit says why.
    said = inside(a, f'CX_TEST_EXIT_FAIL=1 {CX} exit', tmp / 'exit-fail.out')
    check('cx exit returns at once', 'ending' in said and 'DONE-0' in said, said)
    failed = home / '.local/state/cx/exit-failed.json'
    check('a failed stop is kept for the next look', until(failed.exists, 10)
          and 'CX_TEST_EXIT_FAIL' in failed.read_text() and session(a) is not None)
    tm('send-keys', '-t', f'={a}:', '-l', f'{CX} exit 2> {tmp}/exit-again.err')
    tm('send-keys', '-t', f'={a}:', 'Enter')
    check('the next cx exit says why the last one did not end it',
          until(lambda: 'did not end it: stop failed' in (tmp / 'exit-again.err').read_text()
                if (tmp / 'exit-again.err').exists() else False, 20))
    check('cx exit ends A', until(lambda: session(a) is None, 20))
    check('and only A', session(b) is not None)
    if not SSH:
        cross_server(tui, b, D)


def cross_server(tui, b, D):
    """A successor on another server (forced: this fixture has one): the viewer detaches,
    and draws the hand-off card, never its device screen, until it attaches the successor."""
    slot = next((m.group(1) for m in (re.match(r'\s*▌?\s+(\w)\s+orch ²', line)
                                      for line in tui.screen.display) if m), None)
    if slot:
        tui.write(slot.encode())
    check('the TUI attaches B', until(lambda: clients().count(b) == 1, 15), str(clients()) + tui.text())
    until(lambda: '$' in tui.text(), 5)
    out = tmp / 'cross.out'
    pump()
    tui.raw = b''
    tui.write(f'CX_TEST_HANDOFF_DETACH=1 {CX} shell --detach --replace {" ".join(D)} > {out} 2>/dev/null\r'
              .encode())
    check('the launch reports it', until(lambda: out.exists() and out.read_text().strip().endswith('}'), 60))
    res = json.loads(out.read_text().splitlines()[0]) if out.exists() and out.read_text().strip() else {}
    c = res.get('id')
    check('it hands off by detaching', c and res.get('moved') is True
          and not (session(b) or {}).get('switched'), str(res))
    check('the TUI follows to the successor', until(lambda: clients().count(c) == 1, 5), str(clients()))
    raw = tui.raw.decode('utf-8', 'replace')
    check('through the hand-off card, with no device screen', '→ orch ³' in raw and '▌' not in raw,
          repr(raw[-600:]))


@contextlib.contextmanager
def loopback():
    """Device `fixture`: a private sshd on 127.0.0.1 whose helper runs with this HOME and
    state, enrolled under this machine's own id (`machine id:account`, as Info reports)."""
    account = os.environ.get('USER') or subprocess.check_output(['id', '-un'], text=True).strip()
    sshd = shutil.which('sshd') or '/usr/sbin/sshd'
    real_ssh = shutil.which('ssh')
    with socket.socket() as so:
        so.bind(('127.0.0.1', 0))
        port = so.getsockname()[1]
    for name in ('host', 'key'):
        subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(tmp / name)], check=True,
                       timeout=10)
    (tmp / 'authorized').write_text((tmp / 'key.pub').read_text())
    (tmp / 'sshd.conf').write_text(f"""Port {port}
ListenAddress 127.0.0.1
HostKey {tmp}/host
PidFile {tmp}/sshd.pid
AuthorizedKeysFile {tmp}/authorized
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
AllowUsers {account}
""")
    host_key = (tmp / 'host.pub').read_text().split()
    (tmp / 'known').write_text(f'[127.0.0.1]:{port} {host_key[0]} {host_key[1]}\n')
    (tmp / 'client.conf').write_text(f"""Host fixture
 HostName 127.0.0.1
 Port {port}
 User {account}
 IdentityFile {tmp}/key
 IdentitiesOnly yes
 IdentityAgent none
 UserKnownHostsFile {tmp}/known
 GlobalKnownHostsFile /dev/null
 StrictHostKeyChecking yes
""")
    tools = tmp / 'tools'
    tools.mkdir()
    env['PATH'] = f"{tools}{os.pathsep}{env.get('PATH', '/usr/bin:/bin')}"
    device_env = ' '.join(f'{k}={env[k]}' for k in ('HOME', 'XDG_STATE_HOME', 'XDG_CONFIG_HOME',
                                                     'XDG_CACHE_HOME', 'TMUX_TMPDIR', 'SHELL', 'PATH'))
    if LEGACY_ID:  # The device answers as another machine (debug builds only).
        device_env += ' CX_JOIN_MACHINE_ID=0123456789abcdef0123456789abcdef'
    (tools / 'ssh').write_text(f"""#!{sys.executable}
import os,sys
args=sys.argv[1:]
if '-F' in args:
 pos=args.index('-F');del args[pos:pos+2]
# The device's cx is the fixture's (HOME, state and tmux dir private); never the account's
# own ~/.local/bin/cx: any other remote command runs `true`.
if '-G' not in args and '-O' not in args and '-N' not in args and len(args)>2:
 cmd=args[-1]
 if cmd=='exec ~/.local/bin/cx helper':args[-1]={f'exec env {device_env} {HELPER} helper'!r}
 elif cmd.startswith('~/.local/bin/cx native-attach'):args[-1]={f'env {device_env} {HELPER}'!r}+cmd[len('~/.local/bin/cx'):]
 elif cmd!='exit 0':args[-1]='true'
os.execv({real_ssh!r},[{real_ssh!r},'-F',{str(tmp / 'client.conf')!r},*args])
""")
    (tools / 'ssh').chmod(0o700)
    store = home / '.local/state/cx'
    store.mkdir(parents=True, exist_ok=True)
    machine = pathlib.Path('/etc/machine-id').read_text().strip()
    (store / 'devices.json').write_text(json.dumps([dict(
        id='fixture' if LEGACY_ID else f'{machine}:{account}', name='fixture', target='fixture', account=account, host='fixture',
        status='unknown', observed_at=0)]))
    (store / 'devices.json').chmod(0o600)
    daemon = subprocess.Popen([sshd, '-D', '-e', '-f', str(tmp / 'sshd.conf')],
                              stdout=(tmp / 'sshd.log').open('wb'), stderr=subprocess.STDOUT,
                              start_new_session=True)
    try:
        for _ in range(100):
            assert daemon.poll() is None, (tmp / 'sshd.log').read_text()[-400:]
            try:
                with socket.create_connection(('127.0.0.1', port), timeout=0.1):
                    break
            except OSError:
                time.sleep(0.05)
        yield
    finally:
        for master in (store / 'ssh').glob('*') if (store / 'ssh').exists() else ():
            if master.is_socket():
                subprocess.run([real_ssh, '-F', '/dev/null', '-S', str(master), '-O', 'exit', 'cx'],
                               capture_output=True, timeout=5)
        daemon.terminate()
        daemon.wait(timeout=5)


try:
    if SSH:
        with loopback():
            main()
    else:
        main()
finally:
    for v in viewers:
        v.close()
    if SOCKET.exists():
        tm('kill-server')
    shutil.rmtree(tmp, ignore_errors=True)

print(f'{len(failures)} failed' if failures else 'all passed')
sys.exit(1 if failures else 0)
