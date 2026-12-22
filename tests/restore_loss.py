#!/usr/bin/env python3
"""No path loses a session before it has come back: a saver that died, an agent that fails
to start, a second restart, a record or folder that can't be read, a dismissal. Run it
under tests/isolate.sh: python3 tests/restore_loss.py target/debug/cx"""
import signal
from restore_lib import *

LOST = '2c0e7cde-ccfe-4c3e-8c6e-bc9edfccc5fe'


def argv():
    return (home / 'argv').read_text().split('--\n')[-2]


def savers():
    out = []
    for p in pathlib.Path('/proc').iterdir():
        try:
            if p.name.isdigit() and b'session-saver' in (p / 'cmdline').read_bytes().split(b'\0'):
                out.append(int(p.name))
        except OSError:
            pass
    return out


def conv(sid, c=CONV):
    return until(lambda: (sessions().get(sid) or {}).get('conversation') == c)


def say(sid, text):
    tm('send-keys', '-t', f'={sid}:', '-l', text)
    tm('send-keys', '-t', f'={sid}:', 'Enter')
    until(lambda: f'GOT {text}' in screen(sid), 8)


def restore(*a):
    r = cx('restore', *a)
    return r.returncode, r.stdout + r.stderr


try:
    claude = new('claude', '-n', 'worker-a')
    conv(claude)
    # A long-lived cx (the UI, a helper) replaces a saver that died.
    helper = subprocess.Popen([str(CX), 'helper'], env=env, cwd=work, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    ask = json.dumps({'version': 1, 'id': '1', 'op': {'op': 'sessions'}}).encode()

    def look():
        helper.stdin.write(b'CX1 %d\n' % len(ask) + ask)
        helper.stdin.flush()
        line = helper.stdout.readline()
        while not line.startswith(b'CX1 '):
            assert line, 'helper ended'
            line = helper.stdout.readline()
        return json.loads(helper.stdout.read(int(line.split()[1])))
    first = look()
    check('a long-lived cx lists sessions', first.get('error') is None, first)
    check('one saver runs', until(lambda: len(savers()) == 1), savers())
    for p in savers():
        os.kill(p, signal.SIGKILL)
    died = time.time()
    time.sleep(.3)
    check('a killed saver leaves the sessions alone', tm('display', '-p', '-t', f'={claude}:', '#{pane_in_mode}').strip() == '0')

    # Its agent fails to start: offered again, all it had with it.
    say(claude, 'busy now')
    until(lambda: sessions()[claude]['activity'] == 'running')
    restart()
    check('offered as at work', lost()[claude]['working'] is True, lost())
    (home / 'broken').touch()
    code, out = restore('--all')
    check('it had started', code == 0, out)
    cx('restore', '--save')
    new('shell')  # the server stays up without it
    check('and it failed', until(lambda: claude not in sessions(), 12), sessions())
    cx('restore', '--save')
    l = lost()
    check('an agent that failed to start is offered again, still to continue',
          l.get(claude, {}).get('working') is True, (code, out, l))
    (home / 'broken').unlink()
    code, out = restore(claude)
    check('and then resumes its conversation', code == 0 and f'--resume\n{CONV}\n' in argv()
          and 'continue where you stopped' in argv(), (out, argv()))
    # Down again before anything was saved.
    tm('kill-server')
    until(lambda: not tm('list-sessions'), 5)
    check('a second restart right after a restore loses nothing', claude in lost(), lost())
    restore(claude)
    conv(claude)

    # Its record can't be read when saved.
    cx('restore', '--save')
    say(claude, 'hide it')
    until(lambda: not sessions()[claude].get('conversation'))
    restart()
    restore(claude)
    check('a conversation cx could not read last is still resumed', f'--resume\n{CONV}\n' in argv(), argv())
    conv(claude)

    # Its transcript is under another folder than it was started or is in.
    proj, tree = work / 'my proj', work / 'tree'
    proj.mkdir(), tree.mkdir()
    (home / 'next').write_text(LOST)
    sh = new('shell')
    until(lambda: '$' in screen(sh))
    # (Typed into a shell, cx knows an agent by its executable.)
    (tmp / 'exe').mkdir()
    shutil.copy('/bin/bash', tmp / 'exe/claude')
    tm('send-keys', '-t', f'={sh}:', f"cd '{proj}'; {tmp}/exe/claude {fake}/claude", 'Enter')
    check('an agent typed into a shell is known', conv(sh, LOST), sessions()[sh])
    (home / 'next').unlink()
    say(sh, f'go {tree}')
    check('it moved on', until(lambda: sessions()[sh]['directory'] == str(tree)), sessions()[sh])
    # A person's message takes the mark of --prepare back; working again does not.
    say(claude, 'busy again')
    until(lambda: sessions()[claude]['activity'] == 'running')
    say(sh, 'serve it')
    r = cx('restore', '--prepare', '--timeout', '30')
    check('prepare names what the restart ends', r.returncode == 0 and 'background commands end' in r.stdout
          and 'if the one named above' in r.stdout, r.stdout + r.stderr)
    tm('send-keys', '-t', f'={claude}:', 'wake', 'Enter')
    until(lambda: sessions()[claude]['activity'] == 'running')
    cx('restore', '--save')
    until(lambda: sessions()[claude]['activity'] == 'idle')
    restart()
    l = lost()
    check('woken after it stopped, it is still told to continue', l[claude]['working'] is True, l)
    restore(sh)
    check('a conversation under another folder is found', f'--resume\n{LOST}\n' in argv()
          and f'in {proj}\n' in argv(), argv())
    conv(sh, LOST)
    restart()
    logs = list((home / '.claude/projects').glob(f'*/{LOST}.jsonl'))
    moved = [(p, tmp / f'moved{i}') for i, p in enumerate(logs)]
    for a, b in moved:
        a.rename(b)
    code, out = restore(sh)
    check('a conversation that is gone starts nothing and stays', code != 0 and LOST in out
          and sh in lost() and sh not in sessions(), out)
    for a, b in moved:
        b.rename(a)

    # Dismissed by mistake.
    cx('restore', '--dismiss', '--all')
    check('all dismissed', lost() == {}, lost())
    code, out = restore('--undo')
    check('undo brings back all of them', {claude, sh} <= set(lost()), out)
    code, out = restore(sh)
    check('and they still resume', code == 0 and f'--resume\n{LOST}\n' in argv(), out)

    # A shell whose folder is gone.
    gone = work / 'gone'
    gone.mkdir()
    r = cx('shell', '--detach', str(gone))
    g = json.loads(r.stdout.splitlines()[-1])['id']
    until(lambda: '$' in screen(g))
    restart()
    gone.rmdir()
    code, out = restore(g)
    check('a shell whose folder is gone opens at home and says so', code == 0 and 'is gone' in out
          and sessions()[g]['directory'] == str(home), out)

    time.sleep(max(0, 31 - (time.time() - died)))
    for p in savers():
        os.kill(p, signal.SIGKILL)
    until(lambda: not savers(), 5)
    before = look()
    check('a dead saver is replaced while the same cx runs', until(lambda: len(savers()) == 1), (savers(), before))
    helper.stdin.close()
finally:
    finish()
