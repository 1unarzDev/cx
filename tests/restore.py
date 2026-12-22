#!/usr/bin/env python3
"""Sessions a restart ended come back under their ids, or are dismissed (`cx restore`).
The managed tmux server is killed here in place of the device restarting. Run it under
tests/isolate.sh: python3 tests/restore.py target/debug/cx"""
from restore_lib import *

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
    finish()
