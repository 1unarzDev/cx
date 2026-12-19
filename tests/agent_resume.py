#!/usr/bin/env python3
"""`cx resume ID [TEXT]` and `cx sessions --json` `launched_by`, in tests/isolate.sh with a
private HOME, state and tmux dir. A fake Claude (bash copied as `claude`, its ~/.bashrc a
line loop) writes Claude's native session record, so cx sees its idle/busy status the way
it sees a real one (tests/agent_control.py's fake, plus a slow turn and a draft).

resume needs no ownership: a Claude the user started themselves, and one another terminal
started with --detach, are both typed into, from another pane and from outside tmux; `cx
send` still refuses the second. Every refusal is checked twice: `{"sent": false}` with a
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
# The fake agent: native record (pid, procStart, sessionId, status) and a "> " prompt.
# "slow" keeps it busy for a while; "leave a draft" draws Claude's input row with text a
# person left in it (the cursor past it), as cx's draft check reads it.
(home / '.bashrc').write_text(r'''
case "$0" in *claude) ;; *) return ;; esac
REC=$HOME/.claude/sessions/$$.json; mkdir -p "$HOME/.claude/sessions"
START=$(cut -d' ' -f22 /proc/$$/stat)
SID=$(cat /proc/sys/kernel/random/uuid)
rec() { printf '{"pid":%d,"procStart":"%s","sessionId":"%s","cwd":"%s","status":"%s"}' \
  $$ "$START" "$SID" "$PWD" "$1" > "$REC.tmp" && mv "$REC.tmp" "$REC"; }
prompt='> '
rec idle; printf '%s' "$prompt"
while IFS= read -r line; do
  rec busy
  case "$line" in
    slow*) echo "SLOW: $line"; sleep 8;;
    "leave a draft") prompt=$'\xe2\x9d\xaf\xc2\xa0half a thought';;
    *) echo "GOT: $line"; prompt='> ';;
  esac
  sleep 0.5; rec idle; printf '%s' "$prompt"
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

    # --- send is unchanged: only the starter drives `other` ---
    r = cx('send', other, 'SEND-MARK')
    check('cx send still refuses a session another terminal started',
          r.returncode != 0 and 'only that terminal' in r.stderr, r.stderr)
    check('cx send typed nothing', nowhere('SEND-MARK'))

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
        time.sleep(0.5)
        refused('someone typed in the last seconds', user, 'someone typed', 'RESUME-TYPED')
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
