#!/usr/bin/env python3
"""From Enter to something on screen: cx's name shows before cx asks the terminal
anything, and a terminal that answers late, or never, holds the first frame up by 100 ms,
not by the 2 s a second question used to wait. Its keyboard protocol then goes by name.

usage: tests/isolate.sh python tests/opening_pty.py BINARY
"""
import json, pathlib, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import pty_lib  # noqa: E402

pty_lib.isolate()
import perf_harness as ph  # noqa: E402

PUSH = b'\x1b[>15u'
FRAME = 'cx ›'


def main():
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    env = ph.Env(binary)
    failed = []
    try:
        env.env.pop('CX_KITTY_KEYBOARD', None)
        env.env.pop('CX_THEME', None)
        for k in ('SSH_CONNECTION', 'SSH_TTY'):
            env.env.pop(k, None)
        local = dict(id='local', name='thistledown', target=None, account='fx', host='thistledown',
                     status='unknown', observed_at=0)
        (env.state / 'devices.json').write_text(json.dumps([local]))

        def opened(term, answers):
            """(ms to cx's name, ms to the first frame, everything written)"""
            pty_lib.ANSWERS[:] = answers
            best = None
            for _ in range(3):  # the best of three: a busy machine is not a stall
                raw, name, frame = bytearray(), None, None
                t = time.monotonic()
                v = pty_lib.Pty([binary], dict(env.env, TERM=term), env.root, 120, 40)
                while time.monotonic() - t < 5 and frame is None:
                    raw.extend(v.read(.005) or b'')
                    ms = (time.monotonic() - t) * 1000
                    if name is None and v.screen.display[0].startswith(' cx'):
                        name = ms
                    if FRAME in v.text():
                        frame = ms
                end = time.monotonic() + .3
                while time.monotonic() < end:
                    raw.extend(v.read(.02) or b'')
                left = v.text()
                t = time.monotonic()
                closed = v.close()
                closed['ms'] = (time.monotonic() - t) * 1000
                got = (name or 9e9, frame or 9e9, bytes(raw), left, closed)
                best = min(best or got, got, key=lambda g: g[1])
            return best

        def check(what, ok, why):
            print(('ok   ' if ok else 'FAIL ') + what + ('' if ok else f'  ({why})'))
            if not ok:
                failed.append(what)

        name, frame, raw, left, closed = opened('foot', [])
        said = f'name {name:.0f} ms, frame {frame:.0f} ms'
        check('cx shows its name before it waits for the terminal', raw.find(b'cx') < raw.find(b'\x1b]11;?')
              and name < 95, said)
        check('a terminal that never answers holds the frame up by 100 ms', frame < 1000, said)
        check('a late foot still gets the keyboard protocol', raw.count(PUSH) == 1, raw[:200])
        check('nothing of the opening is left in the frame', 'opening' not in left, left)
        check('the terminal is given back, and as soon', closed['termios_restored'] and closed['ms'] < 1500, closed)
        _, frame, raw, _, _ = opened('xterm-256color', [])
        check('an unknown one is not waited for either, nor pushed to', frame < 1000 and PUSH not in raw, frame)
        _, frame, raw, _, _ = opened('xterm-256color', [(b'\x1b[?u', b'\x1b[?0u\x1b[?62c')])
        check('one that answers is asked once', raw.count(b'\x1b[?u') == 1 and raw.count(PUSH) == 1, raw[:200])
        # CX_THEME set: the startup query, and the keyboard question in it, does not run.
        env.env['CX_THEME'] = 'dark'
        _, _, raw, _, _ = opened('foot', [])
        check("cx's name stays up while the keyboard question waits by itself",
              -1 < raw.find(b'\x1b[?u') < raw.find(b'\x1b[1;1H\x1b[2K'), raw[:200])
        print(said)
    finally:
        env.cleanup()
    if failed:
        sys.exit(f'FAILED: {failed}')
    print('PASS')


main()
