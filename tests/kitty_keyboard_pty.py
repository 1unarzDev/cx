#!/usr/bin/env python3
"""Kitty keyboard protocol: a terminal that answers the protocol query gets cx's flags
pushed once cx has the screen; a bare Shift held turns the device's launch row and the
New card to the resume look (and back when let go); Shift+c on the card resumes; the
flags are popped before the attach hands the terminal to tmux (and that pop is settled
by one more query), pushed again when the attach returns, and popped on exit.
`CX_KITTY_KEYBOARD=0` never asks.

usage: tests/isolate.sh python tests/kitty_keyboard_pty.py BINARY

A private HOME inside private namespaces (pty_lib.isolate) with a stand-in `claude` that
records its argv and waits. The PTY plays a kitty-protocol terminal: it answers the
query `CSI ? u` (flags 0) and the DA1 that follows, and the test sends keys the way such
a terminal encodes them with cx's flags (every key as `CSI code ; mods [: event] u`).
"""
import json, pathlib, subprocess, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import pty_lib  # noqa: E402

pty_lib.isolate()
import perf_harness as ph  # noqa: E402

COLS, ROWS = 120, 40
QUERY = b'\x1b[?u'
# DISAMBIGUATE 1 | REPORT_EVENT_TYPES 2 | REPORT_ALTERNATE_KEYS 4 | ALL_KEYS_AS_ESCAPES 8.
PUSH, POP = b'\x1b[>15u', b'\x1b[<1u'
SHIFT_DOWN, SHIFT_UP = b'\x1b[57441;2u', b'\x1b[57441;1:3u'
N_KEY, N_UP = b'\x1b[110u', b'\x1b[110;1:3u'
SHIFT_C, SHIFT_C_UP = b'\x1b[99:67;2u', b'\x1b[99:67;2:3u'
ENTER, ENTER_UP = b'\x1b[13u', b'\x1b[13;1:3u'
CTRL_C = b'\x1b[99;5u'
STANDIN = '''#!/bin/sh
if [ "$1" = --version ]; then echo "9.9.9 (stand-in)"; exit 0; fi
[ "$1" = --help ] && exit 0
echo "claude $* @ $(pwd -P)" >> {log}
echo "STANDIN claude $*"
exec sleep 600
'''


def main():
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    env = ph.Env(binary)
    v = None
    try:
        bin_dir = env.root / 'bin'
        bin_dir.mkdir()
        log = env.root / 'argv.log'
        (bin_dir / 'claude').write_text(STANDIN.format(log=log))
        (bin_dir / 'claude').chmod(0o700)
        env.env['PATH'] = f"{bin_dir}:{env.env['PATH']}"
        env.env['CX_REDUCED_MOTION'] = '1'
        env.env['TERM'] = 'xterm-kitty'
        env.env.pop('CX_KITTY_KEYBOARD', None)
        env.env.pop('CLAUDE_CONFIG_DIR', None)
        here = (env.root / 'src/robot-arm')
        here.mkdir(parents=True)
        here = here.resolve()
        local = dict(id='local', name='thistledown', target=None, account='fx', host='thistledown',
                     status='unknown', observed_at=0)
        (env.state / 'devices.json').write_text(json.dumps([local]))
        sock = str(env.state / 'managed.sock')
        raw = bytearray()

        def text():
            return '\n'.join(v.screen.display)

        def pump(t):
            data = v.read(t)
            if data:
                raw.extend(data)
            return data

        def wait(until, what, limit=12.0):
            end = time.monotonic() + limit
            while not until():
                assert time.monotonic() < end, f'{what}:\n{text()}'
                assert v.proc.poll() is None, f'viewer exited {v.proc.returncode}:\n{text()}'
                pump(.03)
            pump(.05)

        def clients():
            out = subprocess.run(['tmux', '-S', sock, 'list-clients', '-F', '#{client_control_mode}'],
                                 env=env.env, capture_output=True, text=True)
            return [c for c in out.stdout.split() if c != '1']

        def launches():
            return log.read_text().splitlines() if log.exists() else []

        def start_row():
            # The launch row: its label and the keys (inline, or the cards' middle line
            # with the keys on the frame above it).
            rows = v.screen.display
            for i, l in enumerate(rows):
                if ' claude ' in l and ' new…' in l:
                    return l if i == 0 else l + ' ' + rows[i - 1]
            return ''

        proof = []
        # The off switch: no query, nothing pushed.
        off = dict(env.env, CX_KITTY_KEYBOARD='0')
        pty_lib.ANSWERS[:] = [(QUERY, b'\x1b[?0u\x1b[?62c')]
        v = pty_lib.Pty([binary], off, here, COLS, ROWS)
        wait(lambda: 'cx ›' in text(), 'the off viewer drew')
        pump(.5)
        assert QUERY not in raw and PUSH not in raw, f'CX_KITTY_KEYBOARD=0 asked: {bytes(raw)[:200]!r}'
        v.close()
        proof.append('CX_KITTY_KEYBOARD=0 never asks')
        raw.clear()
        # A kitty terminal: asked once, pushed once.
        v = pty_lib.Pty([binary], env.env, here, COLS, ROWS)
        wait(lambda: 'cx ›' in text(), 'the viewer drew')
        if 'plain ssh' in text():
            v.write(b'\x1b[27u')
        wait(lambda: start_row(), "the device's launch row")
        assert raw.count(PUSH) == 1 and raw.find(QUERY) < raw.find(PUSH), f'push: {bytes(raw)[:300]!r}'
        proof.append('query then one push')
        # A bare Shift held: the row's verb and letters turn to resume; let go, back.
        assert start_row().lstrip().startswith('start'), start_row()
        if '-v' in sys.argv:
            print(text())
        v.write(SHIFT_DOWN)
        wait(lambda: start_row().lstrip().startswith('resume') and 'C' in start_row(), 'shift look on the device')
        v.write(SHIFT_UP)
        wait(lambda: start_row().lstrip().startswith('start') and 'c' in start_row() and 'C' not in start_row(), 'shift let go on the device')
        proof.append('held shift flips the launch row')
        # The New card, and its resume look.
        v.write(N_KEY + N_UP)
        wait(lambda: 'New ·' in text(), 'the New card')
        v.write(SHIFT_DOWN)
        # Claude's own card too: its letter does nothing until the device's check for it is back.
        wait(lambda: 'Resume ·' in text() and 'let go of ⇧' in text() and '↻ Claude' in text(),
             'the card in the resume look')
        proof.append('held shift flips the card')
        # Shift+c resumes claude: where first (a device's card, 0.8.16), then its mode
        # (never started here: once); Enter's release is no key; the pop comes before
        # tmux has the terminal.
        mark = len(raw)
        v.write(SHIFT_C)
        wait(lambda: 'resume claude in' in text(), 'where, first')
        v.write(SHIFT_C_UP + SHIFT_UP)
        pump(.2)
        v.write(ENTER)
        v.write(ENTER_UP)
        wait(lambda: 'YOLO' in text(), 'the mode, once')
        v.write(ENTER)
        v.write(ENTER_UP)
        wait(lambda: launches(), 'no launch')
        assert launches()[-1] == f'claude --continue @ {here}', launches()
        wait(lambda: clients(), 'never attached')
        wait(lambda: 'STANDIN' in text(), 'the attached screen')
        after = bytes(raw[mark:])
        pop_at, standin_at = after.find(POP), after.find(b'STANDIN')
        assert 0 <= pop_at < standin_at, f'pop {pop_at} vs attach {standin_at}'
        # The settle round trip: one more query after the pop.
        assert after.find(QUERY, pop_at) > pop_at, 'no settle query after the pop'
        proof.append('pop (and its settle query) before the attach')
        # Detach (raw Ctrl+\: tmux has the legacy encoding now): pushed again.
        mark = len(raw)
        v.write(b'\x1c')
        wait(lambda: not clients() and start_row(), 'detach back to the device')
        assert PUSH in raw[mark:], 'no push after the attach'
        assert start_row().lstrip().startswith('start'), f'shift stayed held: {start_row()}'
        proof.append('pushed again after the attach, shift not held')
        # Exit: popped.
        mark = len(raw)
        v.write(CTRL_C)
        end = time.monotonic() + 8
        while v.proc.poll() is None and time.monotonic() < end:
            pump(.05)
        while pump(.05):
            pass
        assert v.proc.poll() == 0, f'exit {v.proc.poll()}:\n{text()}'
        assert POP in raw[mark:], 'no pop on exit'
        assert raw.count(PUSH) == raw.count(POP), (raw.count(PUSH), raw.count(POP))
        proof.append('popped on exit, pushes == pops')
        v.close()
        v = None
        print('PASS kitty_keyboard_pty: ' + '; '.join(proof))
    finally:
        if v:
            v.close()
        result = env.cleanup()
        if result['remaining'] or result['orphans_ours_stray']:
            raise AssertionError(f'cleanup: {result}')


if __name__ == '__main__':
    main()
