#!/usr/bin/env python3
"""A restored session is watched until it is back: a save that overlaps the restore, an
agent that fails when nothing else runs, a Codex or a transcript cx can't read at the last
look, a second restart, `--undo` past cx's own housekeeping. Run it under
tests/isolate.sh: python3 tests/restore_back.py target/debug/cx [CASE...]"""
import fcntl, signal
from restore_lib import *

MOVED = '2c0e7cde-ccfe-4c3e-8c6e-bc9edfccc5fe'
THREAD, OTHER = '3b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed', '4b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed'
# A fake Codex: it is known by its executable and by the thread log it holds open.
(tmp / 'exe').mkdir()
shutil.copy('/bin/bash', tmp / 'exe/codex')
(fake / 'codex.sh').write_text(r'''case "$1" in --version|-V) echo "codex-cli 0.163.0"; exit;; --help) exit;; esac
printf '%s\n' "$@" >> "$HOME/argv"; echo -- >> "$HOME/argv"
D=$HOME/.codex/sessions/2026/12/21; mkdir -p "$D"
on() { F=$D/rollout-2026-12-21T10-00-00-$1.jsonl
  [ -s "$F" ] || printf '{"type":"session_meta","payload":{"id":"%s","cwd":"%s"}}\n' "$1" "$PWD" > "$F"; exec 9>>"$F"; }
[ -f "$HOME/shut" ] || on @THREAD@; printf '> '
while IFS= read -r l; do case "$l" in shut*) exec 9>&-;; new*) on @OTHER@;; esac; echo "GOT $l"; done
'''.replace('@THREAD@', THREAD).replace('@OTHER@', OTHER))
(fake / 'codex').write_text(f'#!/bin/sh\nexec {tmp}/exe/codex {fake}/codex.sh "$@"\n')
(fake / 'codex').chmod(0o755)


def argv():
    return (home / 'argv').read_text().split('--\n')[-2]


def conv(sid, c=CONV):
    return until(lambda: (sessions().get(sid) or {}).get('conversation') == c)


def say(sid, text):
    tm('send-keys', '-t', f'={sid}:', '-l', text)
    tm('send-keys', '-t', f'={sid}:', 'Enter')
    until(lambda: f'GOT {text}' in screen(sid), 8)


def record(kind, sid):
    try:
        return json.loads((STORE / kind / sid / 'session.json').read_text())
    except OSError:
        return {}


def names(kind):
    return {p.name for p in (STORE / kind).iterdir() if p.name.startswith('cx-')}


def savers():
    return [int(p.name) for p in pathlib.Path('/proc').iterdir() if p.name.isdigit()
            and b'session-saver' in (p / 'cmdline').read_bytes().split(b'\0')]


def save_around(f):
    """A save that listed the sessions just before f() and gets its turn just after."""
    with open(STORE / 'restore.lock', 'r+') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        p = subprocess.Popen([str(CX), 'restore', '--save'], env=env, cwd=work, stdout=subprocess.DEVNULL)
        time.sleep(1.2)
        p.send_signal(signal.SIGSTOP)
    out = f()
    p.send_signal(signal.SIGCONT)
    p.wait()
    return out


def overlap():
    keep, c = new('shell'), new('claude')
    conv(c)
    restart()
    lost()
    cx('restore', keep)
    (home / 'broken').touch()
    save_around(lambda: cx('restore', c))
    check('a save under way does not take a restored session for gone',
          c not in names('lost') | names('dismissed') and record('live', c).get('back'),
          (names('lost'), names('dismissed')))
    until(lambda: c not in sessions(), 12)
    cx('restore', '--save')
    check('its agent failed: offered again', c in lost())
    (home / 'broken').unlink()
    s = new('shell')
    restart()
    lost()
    cx('restore', keep)
    save_around(lambda: cx('restore', s))
    cx('kill', s, '-y')
    cx('restore', '--save')
    check('a session stopped on purpose is not offered', s not in lost(), lost())


def alone():
    c = new('claude')
    conv(c)
    restart()
    lost()
    for p in savers():
        os.kill(p, signal.SIGKILL)
    (home / 'broken').touch()
    r = cx('restore', c)
    until(lambda: c not in sessions(), 12)
    check('an agent that failed is offered though nothing else runs',
          until(lambda: (lost().get(c) or {}).get('failed_at'), 8), (r.stdout, r.stderr, lost()))
    check('and cx restore says why', 'ended right after it was restored' in cx('restore').stdout)


def codex():
    c = new('codex')
    check('a Codex thread is known', conv(c, THREAD), sessions())
    cx('restore', '--save')
    say(c, 'shut')
    check('cx cannot read it now', until(lambda: not sessions()[c].get('conversation')), sessions())
    restart()
    lost()
    (home / 'shut').touch()
    r = cx('restore', c)
    check('Codex resumes its exact thread', THREAD in argv(), argv())
    check('and it says cx went by the last it saw', 'last' in r.stdout, r.stdout + r.stderr)
    until(lambda: c in sessions())
    # Never readable since the restore: still the thread it was restored to.
    p = STORE / 'live' / c / 'session.json'
    old = json.loads(p.read_text())
    old['back']['at'] -= 200
    p.write_text(json.dumps(old))
    cx('restore', '--save')
    check('it stays known by what it was restored to', record('live', c)['session'].get('conversation') == THREAD,
          record('live', c).get('session'))
    say(c, 'new')
    cx('restore', '--save')
    check('on other threads, the old one is not kept', not record('live', c)['session'].get('conversation')
          or record('live', c)['session']['conversation'] != THREAD, record('live', c)['session'])


def moved():
    proj = work / 'old name'
    proj.mkdir()
    (home / 'next').write_text(MOVED)
    c = json.loads(cx('claude', '--detach', str(proj)).stdout.splitlines()[-1])['id']
    conv(c, MOVED)
    log = next((home / '.claude/projects').glob(f'*/{MOVED}.jsonl'))
    other = home / '.claude/projects/-elsewhere'
    other.mkdir()
    log.rename(other / log.name)
    (home / 'next').unlink()
    shutil.rmtree(STORE / 'live' / c, ignore_errors=True)
    restart()
    r = cx('restore', c)
    check('a conversation whose log lies elsewhere is not taken for empty', r.returncode != 0 and c in lost(),
          r.stdout + r.stderr)


def twice():
    c = new('claude')
    conv(c)
    say(c, 'busy')
    until(lambda: sessions()[c]['activity'] == 'running')
    restart()
    cx('restore', '--all')
    conv(c)
    cx('restore', '--save')
    tm('kill-server')
    until(lambda: not tm('list-sessions'), 5)
    l = lost().get(c, {})
    check('down again before its turn began: still shown as at work', l.get('working') is True, l)
    check('a restart is not a failed restore', not l.get('failed_at'), l)
    # Its turn began, and ended: nothing is left to continue.
    cx('restore', '--all')
    conv(c)
    say(c, 'busy')
    until(lambda: sessions()[c]['activity'] == 'running')
    cx('restore', '--save')
    say(c, 'about to restart')
    until(lambda: sessions()[c]['activity'] == 'idle')
    restart()
    check('one that had its turn is not shown as at work', lost()[c]['working'] is False, lost())


def undo():
    a, b = new('shell'), new('claude')
    conv(b)
    restart()
    lost()
    # A restore cut off after its terminal started leaves its record in `lost`.
    shutil.copytree(STORE / 'lost' / b, tmp / 'keep')
    cx('restore', '--dismiss', a)
    time.sleep(1.1)
    cx('restore', b)
    conv(b)
    shutil.copytree(tmp / 'keep', STORE / 'lost' / b)
    lost()
    cx('restore', '--save')
    time.sleep(1.1)
    r = cx('restore', '--undo')
    check('undo brings back what its user dismissed, not what cx put aside', set(lost()) == {a}, r.stdout)


try:
    for case in sys.argv[2:] or ['overlap', 'alone', 'codex', 'moved', 'twice', 'undo']:
        print(f'-- {case}', flush=True)
        globals()[case]()
        tm('kill-server')
        until(lambda: not tm('list-sessions'), 5)
        cx('restore', '--dismiss', '--all')
        shutil.rmtree(STORE)
        for f in ('broken', 'next', 'shut'):
            (home / f).unlink(missing_ok=True)
finally:
    finish()
