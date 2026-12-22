#!/usr/bin/env python3
"""Sessions a restart ended come back under their ids, or are dismissed (`cx restore`).
The managed tmux server is killed here in place of the device restarting. Run it under
tests/isolate.sh: python3 tests/restore.py target/debug/cx"""
import json, os, pathlib, shutil, subprocess, sys, tempfile, time

CX = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else 'target/debug/cx').resolve()
tmp = pathlib.Path(tempfile.mkdtemp(prefix='cx-restore-'))
home, work, fake = tmp / 'home', tmp / 'work', tmp / 'bin'
for d in (home, work, fake, tmp / 'tmux'):
    d.mkdir(mode=0o700)
CONV = '1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed'
# A fake Claude: writes the session record and transcript the real one does, and what it
# was started with. `busy` in its prompt leaves it at work.
(fake / 'claude').write_text(r'''#!/bin/bash
case "$1" in --version|-v) echo "2.1.354 (Claude Code)"; exit;; esac
printf '%s\n' "$@" >> "$HOME/argv"; echo -- >> "$HOME/argv"
SID=@CONV@; P=$HOME/.claude/projects/$(pwd -P | sed 's/[^A-Za-z0-9]/-/g')
mkdir -p "$P" "$HOME/.claude/sessions"
T=$(sed 's/.*) //' /proc/$$/stat | cut -d' ' -f20)
rec() { printf '{"pid":%s,"sessionId":"%s","cwd":"%s","startedAt":1,"procStart":"%s","version":"2.1.354","kind":"interactive","entrypoint":"cli","status":"%s"}' \
  $$ $SID "$PWD" "$T" "$1" > "$HOME/.claude/sessions/$$.json"; }
printf '{"type":"user","message":{"role":"user","content":"hi"},"sessionId":"%s","cwd":"%s"}\n' $SID "$PWD" >> "$P/$SID.jsonl"
rec idle; printf '\xe2\x9d\xaf\xc2\xa0'
while IFS= read -r l; do case "$l" in *restart*soon*|*'about to restart'*) rec idle;; *busy*) rec busy;; *serve*) rec shell;; esac; echo "GOT $l"; printf '\xe2\x9d\xaf\xc2\xa0'; done
'''.replace('@CONV@', CONV))
(fake / 'claude').chmod(0o755)
env = {k: v for k, v in os.environ.items() if k not in ('TMUX', 'TMUX_PANE', 'CX_MANAGED_SESSION')}
env.update(HOME=str(home), XDG_STATE_HOME=str(home / '.local/state'), XDG_CONFIG_HOME=str(home / '.config'),
           TMUX_TMPDIR=str(tmp / 'tmux'), SHELL='/bin/bash', TERM='xterm-256color',
           PATH=f"{fake}:{os.environ['PATH']}")
(home / '.bash_profile').write_text(f'PATH={fake}:$PATH\nPS1="$ "\nHISTFILE=$HOME/hist\n')
SOCKET = home / '.local/state/cx/managed.sock'
STORE = home / '.local/state/cx/restore'
failures = []


def check(name, ok, detail=''):
    print(('ok   ' if ok else 'FAIL ') + name + ('' if ok else f'  ({str(detail)[:900]})'), flush=True)
    if not ok:
        failures.append(name)


def cx(*a, timeout=60):
    return subprocess.run([str(CX), *a], env=env, cwd=work, capture_output=True, text=True, timeout=timeout)


def tm(*a):
    return subprocess.run(['tmux', '-S', str(SOCKET), *a], env=env, capture_output=True, text=True).stdout


def until(cond, seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        if cond():
            return True
        time.sleep(.1)
    return bool(cond())


def sessions():
    return {s['id']: s for s in json.loads(cx('sessions').stdout or '[]') if not s['external']}


def lost():
    return {l['id']: l for l in json.loads(cx('restore', '--json').stdout or '[]')}


def screen(sid):
    return tm('capture-pane', '-p', '-S', '-', '-t', f'={sid}:')


def restart():
    """The device goes down: saved, then every session gone at once."""
    r = cx('restore', '--save')
    check('saved', r.returncode == 0, r.stdout + r.stderr)
    tm('kill-server')
    until(lambda: not tm('list-sessions'), 5)


def new(provider, *a):
    r = cx(provider, '--detach', str(work), *a)
    check(f'{provider} started', r.returncode == 0, r.stdout + r.stderr)
    return json.loads(r.stdout.splitlines()[-1])['id']


try:
    sh, other, claude = new('shell'), new('shell'), new('claude', '-n', 'worker-a')
    until(lambda: '$' in screen(sh))
    (work / 'deep').mkdir()
    tm('send-keys', '-t', f'={sh}:', 'cd deep; echo MARK-$((40+2)); sleep 987', 'Enter')
    until(lambda: 'MARK-42' in screen(sh))
    until(lambda: (sessions().get(claude) or {}).get('conversation') == CONV)
    tm('send-keys', '-t', f'={claude}:', 'busy now', 'Enter')
    check('the agent is at work', until(lambda: sessions()[claude]['activity'] == 'running'), sessions()[claude])
    check('nothing to restore while they run', lost() == {}, lost())
    check('a saver runs under the server', until(lambda: (STORE / 'beat').exists()))
    restart()
    l = lost()
    check('all three are offered', set(l) == {sh, other, claude}, l)
    check("the shell's command history was kept",
          'echo MARK' in ((home / 'hist').read_text() if (home / 'hist').exists() else ''))
    check('the agent was at work, the shell ran sleep',
          l.get(claude, {}).get('working') is True and l.get(sh, {}).get('command') == 'sleep', l)
    check('nothing started by itself', sessions() == {}, sessions())
    r = cx('restore', '--dismiss', other)
    check('one is dismissed', r.returncode == 0 and set(lost()) == {sh, claude}, r.stdout + r.stderr)
    r = cx('restore', '--all')
    check('the rest are restored', r.returncode == 0, r.stdout + r.stderr)
    now = sessions()
    check('under their ids', set(now) == {sh, claude}, now)
    check('and off the list', lost() == {}, lost())
    check('the shell shows what it showed', until(lambda: 'MARK-42' in screen(sh)), screen(sh))
    check('it says what ran, and does not run it', 'was running: sleep 987' in screen(sh)
          and now[sh]['activity'] != 'running sleep', screen(sh))
    check('in its folder', now[sh]['directory'] == str(work / 'deep'), now[sh]['directory'])
    argv = (home / 'argv').read_text().split('--\n')[-2]
    check('the agent resumes its exact conversation', f'--resume\n{CONV}\n' in argv, argv)
    check('and is told to continue', 'continue where you stopped' in argv, argv)
    check('with its name', now[claude]['name'] == 'worker-a', now[claude])
    r = cx('send', 'worker-a', 'AFTER')
    check('its starter still drives it by name', r.returncode == 0 and until(lambda: 'GOT AFTER' in screen(claude)),
          r.stdout + r.stderr + screen(claude))
    # Stopped on purpose: not offered.
    cx('kill', sh, '-y')
    # Brought to a checkpoint first: idle by then, and still told to continue.
    tm('send-keys', '-t', f'={claude}:', 'busy again', 'Enter')
    until(lambda: sessions()[claude]['activity'] == 'running')
    r = cx('restore', '--prepare', '--timeout', '30')
    check('prepare stops the working agent and says ready', r.returncode == 0 and 'ready to restart' in r.stdout
          and 'worker-a (claude): stopped' in r.stdout, r.stdout + r.stderr)
    check('it was told of the restart', 'GOT This device is about to restart' in screen(claude), screen(claude))
    r = cx('restore', '--cancel')
    check('cancelled, it is told to go on', r.returncode == 0
          and until(lambda: 'GOT The restart is not happening' in screen(claude)), r.stdout + r.stderr)
    tm('send-keys', '-t', f'={claude}:', 'busy again', 'Enter')
    until(lambda: sessions()[claude]['activity'] == 'running')
    cx('restore', '--prepare', '--timeout', '30')
    check('idle before the restart', sessions()[claude]['activity'] == 'idle', sessions()[claude])
    restart()
    check('and still offered as at work', lost()[claude]['working'] is True, lost())
    cx('restore', '--all')
    argv = (home / 'argv').read_text().split('--\n')[-2]
    check('and told to continue', 'continue where you stopped' in argv, argv)
    # Idle, its background command running.
    until(lambda: (sessions().get(claude) or {}).get('conversation') == CONV)
    tm('send-keys', '-t', f'={claude}:', 'serve', 'Enter')
    until(lambda: 'GOT serve' in screen(claude))
    time.sleep(.3)
    restart()
    cx('restore', '--all')
    argv = (home / 'argv').read_text().split('--\n')[-2]
    check('an idle one is told its background commands stopped', 'background commands you had running' in argv, argv)
    until(lambda: (sessions().get(claude) or {}).get('conversation') == CONV)
    restart()
    check('a stopped session is not offered', set(lost()) == {claude}, lost())
    r = cx('restore', '--all', '--dismiss')
    check('all dismissed', r.returncode == 0 and lost() == {}, r.stdout + r.stderr)
finally:
    tm('kill-server')
    shutil.rmtree(tmp, ignore_errors=True)
print(f'{len(failures)} failed' if failures else 'all passed')
sys.exit(1 if failures else 0)
