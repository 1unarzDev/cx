#!/usr/bin/env python3
"""`cx resume ID [TEXT]` and `cx sessions --json` `launched_by`, in tests/isolate.sh with a
private HOME, state and tmux dir. A fake Claude (bash copied as `claude`, its ~/.bashrc a
line loop) writes Claude's native session record, so cx sees its idle/busy status the way
it sees a real one (tests/agent_control.py's fake, plus a slow turn and a draft).

resume needs no ownership: a Claude the user started themselves, and one another terminal
started with --detach, are both typed into, from another pane and from outside tmux; `cx
send` and `cx clear` reach the second only while it is a named worker (-n), and never over
a draft or someone's typing. Every refusal is checked twice: `{"sent": false}` with a
non-zero exit, and that no byte reached any pane (each pane's output is logged with
pipe-pane; a refused marker must appear in none of them).

  python tests/agent_resume.py [path/to/cx]
"""
import json, os, pathlib, pty, shutil, signal, subprocess, sys, tempfile, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import isolation  # noqa: E402

isolation.isolate()
ROOT = pathlib.Path(__file__).resolve().parent.parent
CX = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / 'target/debug/cx').resolve()
tmp = pathlib.Path(tempfile.mkdtemp(prefix='cx-rs-', dir='/tmp'))  # short: sun_path
home, fake, proj, logs = tmp / 'home', tmp / 'bin', tmp / 'home/proj', tmp / 'logs'
for d in (home, fake, proj, logs, tmp / 'tmux', tmp / 'agent'):
    d.mkdir(parents=True, exist_ok=True)
shutil.copy2(shutil.which('bash'), tmp / 'agent/claude')
(fake / 'claude').write_text(f'''#!/bin/sh
[ "$1" = --version ] && {{ echo "2.1.0 (fake)"; exit 0; }}
exec {tmp}/agent/claude -i
''')
(fake / 'claude').chmod(0o755)
# The fake agent: native record (pid, procStart, sessionId, status) and Claude's input row.
# "slow" keeps it busy for a while; "leave a draft" draws Claude's input row with text a
# person left in it (the cursor past it), as cx's draft check reads it.
(home / '.bashrc').write_text(r'''
case "$0" in *claude) ;; *) return ;; esac
REC=$HOME/.claude/sessions/$$.json; mkdir -p "$HOME/.claude/sessions"
START=$(cut -d' ' -f22 /proc/$$/stat)
SID=$(cat /proc/sys/kernel/random/uuid)
rec() { printf '{"pid":%d,"procStart":"%s","sessionId":"%s","cwd":"%s","status":"%s"}' \
  $$ "$START" "$SID" "$PWD" "$1" > "$REC.tmp" && mv "$REC.tmp" "$REC"; }
# Claude's input row (`❯` and a no-break space), drawn with room below for a wrapped
# line; a submitted line is echoed with a plain space, and the box is back while it works.
box() { printf '\n\n\n\n\033[4A\033[s\xe2\x9d\xaf\xc2\xa0%s' "$1"; }
draft=''
rec idle; box ''
while IFS= read -r line; do
  printf '\033[u\033[J\xe2\x9d\xaf %s\n' "$line"
  rec busy; t=0.5
  case "$line" in
    slow*) echo "SLOW: $line"; t=8;;
    /clear) SID=$(cat /proc/sys/kernel/random/uuid); echo "(no content)"; draft='';;
    "leave a draft") draft='half a thought';;
    *) echo "GOT: $line"; draft='';;
  esac
  box "$draft"; sleep $t; rec idle
done
exit
''')
env = dict(os.environ, HOME=str(home), XDG_STATE_HOME=str(home / '.local/state'),
           XDG_CONFIG_HOME=str(home / '.config'), XDG_CACHE_HOME=str(home / '.cache'),
           TMUX_TMPDIR=str(tmp / 'tmux'), SHELL='/bin/sh', TERM='xterm-256color',
           PATH=f"{fake}:{os.environ.get('PATH', '/usr/bin:/bin')}")
env.pop('TMUX', None)
env.pop('TMUX_PANE', None)
SOCKET = home / '.local/state/cx/managed.sock'
REGISTRY = home / '.local/state/cx/agent-sessions.json'
failures = []


def check(name, ok, detail=''):
    print(('ok   ' if ok else 'FAIL ') + name + (f'  ({detail})' if detail and not ok else ''))
    if not ok:
        failures.append(name)


def cx(*args, extra=None, timeout=120):
    return subprocess.run([str(CX), *args], env=dict(env, **(extra or {})), cwd=proj,
                          capture_output=True, text=True, timeout=timeout)


def tm(*args):
    assert str(SOCKET).startswith(str(tmp)), 'only the fixture server'
    return subprocess.run(['tmux', '-S', str(SOCKET), *args], env=env, capture_output=True,
                          text=True, timeout=10).stdout


def listing():
    return json.loads(cx('sessions', '--json').stdout)


def session(sid):
    return next((s for s in listing() if s['id'] == sid), None)


def screen(sid):
    return cx('read', sid, '--screen').stdout


def until(cond, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if cond():
            return True
        time.sleep(0.25)
    return False


def idle(sid):
    return until(lambda: (session(sid) or {}).get('activity') == 'idle', 20) and time.sleep(1.2) is None


piped = set()


def pipe_all():
    for pane in tm('list-panes', '-a', '-F', '#{pane_id}').split():
        if pane not in piped:
            tm('pipe-pane', '-t', pane, f"cat >> {logs}/{pane.lstrip('%')}.log")
            piped.add(pane)


def nowhere(marker):
    time.sleep(0.5)
    return not any(marker in p.read_text(errors='replace') for p in logs.glob('*.log'))


def logged(marker):
    time.sleep(0.5)
    return sum(p.read_text(errors='replace').count(marker) for p in logs.glob('*.log'))


def resume(*args, extra=None):
    r = cx('resume', *args, extra=extra)
    try:
        out = json.loads(r.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        out = {}
    return r, out


def refused(name, sid, says, marker, extra=None):
    r, out = resume(sid, marker, extra=extra)
    check(f'{name}: refused as JSON, exit 1', r.returncode == 1 and out.get('sent') is False
          and says in (out.get('why') or ''), r.stdout + r.stderr)
    check(f'{name}: nothing reached any pane', nowhere(marker))


def run():
    # The user's own Claude, never started with --detach.
    user = json.loads(cx('new', '--provider', 'claude', '--directory', str(proj),
                         '--name', 'user-claude').stdout)['id']
    # One another terminal started with --detach: cx send is only that terminal's.
    other = json.loads(cx('claude', '--detach', str(proj), '-n', 'theirs').stdout.splitlines()[0])['id']
    reg = json.loads(REGISTRY.read_text())
    for o in reg:
        if o['id'] == other:
            o['owner'] = f'{SOCKET}:%999'
    REGISTRY.write_text(json.dumps(reg))
    # An orchestrator shell, and a shell session (not Claude).
    orch = json.loads(cx('shell', '--detach', str(proj), '-n', 'orch').stdout)['id']
    check('all are listed', until(lambda: all(session(i) for i in (user, other, orch)), 30))
    idle(user)
    idle(other)
    pipe_all()

    # --- launched_by in the listing; --json is the plain listing ---
    rows = {s['id']: s for s in listing()}
    plain = json.loads(cx('sessions').stdout)
    check('--json prints the same array as plain', sorted(s['id'] for s in plain) == sorted(rows)
          and all(set(s) == set(rows[s['id']]) for s in plain))
    check('the existing launcher field (its shell) is kept', all('launcher' in s for s in plain))
    check('a session the user started has launched_by null', rows[user]['launched_by'] is None,
          str(rows[user].get('launched_by')))
    check('one started from another terminal names that pane', rows[other]['launched_by']
          == {'pane': f'{SOCKET}:%999', 'session': None}, str(rows[other].get('launched_by')))
    check('one started outside tmux: pane null', rows[orch]['launched_by']
          == {'pane': None, 'session': None}, str(rows[orch].get('launched_by')))
    inner_json = tmp / 'inner.json'
    cx('send', orch, f'{CX} shell --detach > {inner_json}')
    check('a session starts one from inside its pane', until(
        lambda: inner_json.exists() and inner_json.read_text().strip().endswith('}')), screen(orch))
    inner = json.loads(inner_json.read_text())['id']
    by = (session(inner) or {}).get('launched_by') or {}
    check('launched_by names the cx session of the starting pane', by.get('session') == orch
          and (by.get('pane') or '').startswith(f'{SOCKET}:%'), str(by))
    pipe_all()

    # --- cx send: a named worker (-n) takes it from any terminal; an unnamed one does not ---
    r = cx('send', other, 'SEND-NAMED')
    check('cx send reaches a named worker another terminal started', r.returncode == 0
          and until(lambda: 'GOT: SEND-NAMED' in screen(other)), r.stderr + screen(other))
    idle(other)

    # Launched without -n (its name is derived), then owned by another terminal.
    unnamed = json.loads(cx('claude', '--detach', str(proj)).stdout.splitlines()[0])['id']
    reg = json.loads(REGISTRY.read_text())
    for o in reg:
        if o['id'] == unnamed:
            o['owner'] = f'{SOCKET}:%998'
    REGISTRY.write_text(json.dumps(reg))
    check('a launch without -n is not named', not next(o for o in reg if o['id'] == unnamed)['named'])
    idle(unnamed)
    pipe_all()
    r = cx('send', unnamed, 'SEND-MARK')
    check('cx send still refuses an unnamed session another terminal started',
          r.returncode != 0 and 'only that terminal' in r.stderr and 'owner-only' in r.stderr, r.stderr)
    r = cx('clear', unnamed, '--discard')
    check('so does cx clear', r.returncode != 0 and 'owner-only' in r.stderr, r.stderr)
    r = cx('compact', unnamed)
    check('and cx compact', r.returncode != 0 and 'owner-only' in r.stderr, r.stderr)
    check('cx send typed nothing', nowhere('SEND-MARK') and nowhere('/clear') and nowhere('/compact'))
    cx('kill', unnamed, '--yes')

    # --- allowed: from outside tmux, default text; from another pane ---
    r, out = resume(user)
    check('from outside tmux: sent, exit 0', r.returncode == 0 and out == {'sent': True, 'why': None},
          r.stdout + r.stderr)
    check('the default text arrived, then Enter',
          until(lambda: 'GOT: continue where you stopped' in screen(user)), screen(user))
    idle(other)
    out_file = tmp / 'from-pane.json'
    cx('send', orch, f'{CX} resume {other} "the pool is back; continue" > {out_file}; echo DONE-$((40+2))')
    check('from another pane: the text arrived', until(
        lambda: 'GOT: the pool is back; continue' in screen(other)), screen(other))
    check('from another pane: sent as JSON', until(lambda: 'DONE-42' in screen(orch))
          and json.loads(out_file.read_text()) == {'sent': True, 'why': None},
          out_file.read_text() if out_file.exists() else screen(orch))
    idle(user)
    idle(other)

    # --- refusals ---
    refused('a shell session', orch, 'not Claude', 'RESUME-SHELL')
    refused('an unknown id', 'cx-' + '0' * 64, 'not a session on this device', 'RESUME-UNKNOWN')
    refused('a name, not an id', 'user-claude', 'not a session on this device', 'RESUME-NAME')
    # Its own terminal: the caller runs in that Claude's pane.
    me = session(user)
    pane = tm('display-message', '-p', '-t', me['terminal']['session_id'], '#{pane_id}').strip()
    number = me['terminal']['session_id'].lstrip('$')
    inside = {'TMUX': f"{SOCKET},{me['terminal']['server_pid']},{number}", 'TMUX_PANE': pane}
    refused('its own terminal', user, 'this terminal itself', 'RESUME-SELF', extra=inside)
    # Busy: a turn still running.
    cx('resume', user, 'slow turn')
    check('the slow turn runs', until(lambda: (session(user) or {}).get('activity') == 'running', 10))
    refused('a busy session', user, 'busy', 'RESUME-BUSY')
    idle(user)
    # A draft in its input box.
    cx('resume', user, 'leave a draft')
    check('a draft shows', until(lambda: 'half a thought' in screen(user), 10), screen(user))
    idle(user)
    refused('a draft in its input box', user, 'draft', 'RESUME-DRAFT')
    # Someone typing through an attached client (the draft row put back to "> " first, by
    # the fixture itself).
    tm('send-keys', '-t', pane, 'reset', 'Enter')
    check('the draft is gone', until(lambda: 'GOT: reset' in screen(user), 10), screen(user))
    idle(user)
    pid, fd = pty.fork()
    if pid == 0:
        os.execvpe('tmux', ['tmux', '-S', str(SOCKET), 'attach', '-t', me['terminal']['session_id']],
                   dict(env, TERM='xterm-256color'))
    try:
        time.sleep(1.5)
        os.write(fd, b'x')
        # Past the 1 s output settle (its echo), well inside the 5 s typing window: the
        # refusal is for the typing, not "only just went idle".
        time.sleep(1.5)
        refused('someone typed in the last seconds', user, 'someone typed', 'RESUME-TYPED')
        # Someone looking, not typing: switching to the terminal (focus) and moving the
        # mouse are client input to tmux too. With the box empty it is typed into once
        # they are quiet, never refused (the review board's answers sat held on this).
        # Claude redraws on focus, so its output is new as well.
        tty = tm('display-message', '-p', '-t', pane, '#{pane_tty}').strip()

        def look(what):
            os.write(fd, what)
            time.sleep(.2)
            with open(tty, 'w') as screen_out:
                screen_out.write('\x1b7\x1b8')
        tm('send-keys', '-t', pane, 'BSpace')
        tm('send-keys', '-t', pane, 'reset', 'Enter')
        idle(user)
        for name, what in (('focus', b'\x1b[I'), ('the mouse', b'\x1b[<35;10;10M')):
            look(what)
            r = cx('resume', user, '--check')
            check(f'{name} just now: --check says ready', r.returncode == 0
                  and json.loads(r.stdout) == {'ready': True, 'why': None}, r.stdout + r.stderr)
            look(what)
            word = 'LOOKED-' + name.split()[-1].upper()
            r, out = resume(user, word)
            check(f'{name} just now: sent', out.get('sent') is True
                  and until(lambda: f'GOT: {word}' in screen(user)), r.stdout + r.stderr)
            idle(user)
    finally:
        os.kill(pid, signal.SIGTERM)
        os.waitpid(pid, 0)
        os.close(fd)

    # --- a named worker driven from another terminal keeps the input checks ---
    idle(other)
    r = cx('clear', other, '--discard')
    check('cx clear reaches an idle named worker', r.returncode == 0
          and json.loads(r.stdout.splitlines()[-1]).get('cleared') is True, r.stdout + r.stderr)
    idle(other)
    cleared_before = logged('/clear')
    cx('resume', other, 'leave a draft')
    check('its draft shows', until(lambda: 'half a thought' in screen(other), 10), screen(other))
    idle(other)
    r = cx('send', other, 'SEND-DRAFT', timeout=60)
    check('cx send waits out, then refuses, its draft', r.returncode != 0 and 'draft' in r.stderr, r.stderr)
    check('nothing typed over the draft', nowhere('SEND-DRAFT'))
    r = cx('send', other, 'FORCE-PEER', '--force', timeout=60)
    check('--force is only the starter\'s', r.returncode != 0 and '--force' in r.stderr, r.stderr)
    check('nothing forced over the draft', nowhere('FORCE-PEER'))
    r = cx('clear', other, '--discard', timeout=90)
    check('cx clear refuses its draft too', r.returncode != 0 and 'draft' in r.stderr, r.stderr)
    check('no /clear typed over the draft', logged('/clear') == cleared_before, str(cleared_before))
    o = session(other)
    opane = tm('display-message', '-p', '-t', o['terminal']['session_id'], '#{pane_id}').strip()
    tm('send-keys', '-t', opane, 'reset', 'Enter')
    check('its draft is gone', until(lambda: 'GOT: reset' in screen(other), 10), screen(other))
    idle(other)
    pid, fd = pty.fork()
    if pid == 0:
        os.execvpe('tmux', ['tmux', '-S', str(SOCKET), 'attach', '-t', o['terminal']['session_id']],
                   dict(env, TERM='xterm-256color'))
    try:
        time.sleep(1.5)
        send = subprocess.Popen([str(CX), 'send', other, 'SEND-TYPED'], env=env, cwd=proj,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        while send.poll() is None:  # someone keeps typing
            os.write(fd, b'x')
            time.sleep(1)
        err = send.stderr.read()
        check('cx send refuses while someone types there', send.returncode != 0
              and 'someone typed' in err, err)
        check('nothing typed over their typing', nowhere('SEND-TYPED'))
    finally:
        os.kill(pid, signal.SIGTERM)
        os.waitpid(pid, 0)
        os.close(fd)

    check('every session is still running', all(session(i) for i in (user, other, orch, inner)))
    for sid in (inner, orch, other, user):
        cx('kill', sid, '--yes')


try:
    run()
finally:
    if SOCKET.exists():
        tm('kill-server')
    shutil.rmtree(tmp, ignore_errors=True)

print(f'{len(failures)} failed' if failures else 'all passed')
sys.exit(1 if failures else 0)
