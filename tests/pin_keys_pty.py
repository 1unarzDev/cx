#!/usr/bin/env python3
"""`P` pins the focused tile on this device's screen, visibly, and the pin lasts.

usage: pin_keys_pty.py BINARY

A private HOME with three managed shells; the viewer runs on a 160x44 PTY.
  * Move the focus to the last tile and press `P` (Shift+p, as a terminal sends it):
    that tile moves to the front, wears the pin mark and its place (`✦1`) and the pin
    rule across its header, and the notice says Pinned. This device keeps the pin
    (`pins-v1`: its state's device-pins.json, keyed by runtime identity).
  * It stays through the listings the watch pushes (they carry the device's pins).
  * Quit and start the viewer again: the pin is still there (the same runtime).
  * `P` again unpins it, here and on the device.
Before 0.8.14 Ctrl+P's pin row named `p`, a session slot key that pins nothing, and the
pin's only sign was a small mark.
"""
import json, pathlib, re, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import perf_harness as ph  # noqa: E402
import pty_lib  # noqa: E402

COLS, ROWS = 160, 44
NAMES = ['pin-a', 'pin-b', 'pin-c']
RIGHT, DOWN = b'\x1b[C', b'\x1b[B'
MARK = '✦'
RULE = '━━━━'


def main():
    pty_lib.isolate()
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    env = ph.Env(binary)
    viewer = None
    try:
        for i, name in enumerate(NAMES):
            folder = env.root / f'work-{i}'
            folder.mkdir()
            made = env.cx('new', '--directory', str(folder), '--name', name, '--key', name)
            assert made.returncode == 0, f'cx new {name} failed'
        env.env['CX_REDUCED_MOTION'] = '1'

        def start():
            v = pty_lib.Pty([binary], env.env, env.root, COLS, ROWS)
            return v

        viewer = start()
        text = lambda: '\n'.join(viewer.screen.display)  # noqa: E731

        def settle(until, what, limit=6.0):
            end = time.monotonic() + limit
            while not until():
                assert time.monotonic() < end, f'{what}:\n{text()}'
                assert viewer.proc.poll() is None, f'viewer exited {viewer.proc.returncode}:\n{text()}'
                viewer.read(.03)
            viewer.read(.05)

        def order():
            return [m.group(0) for m in re.finditer(r'pin-[a-c]', text())]

        def focused():
            for line in viewer.screen.display:
                at = line.find('▌')
                if at < 0:
                    continue
                m = re.search(r'pin-[a-c]', line[at:].split('│')[0])
                if m:
                    return m.group(0)
            return None

        def steady():
            settle(lambda: all(n in text() for n in NAMES), 'the tiles never appeared', 15)
            settle(lambda: text().count('idle') >= len(NAMES), 'the shells never went idle', 10)
            end, last, since = time.monotonic() + 10, None, time.monotonic()
            while time.monotonic() - since < 1.5:
                assert time.monotonic() < end, f'the tiles never settled: {order()}'
                if order() != last:
                    last, since = order(), time.monotonic()
                viewer.read(.1)

        def device_pins():
            path = env.state / 'device-pins.json'
            return len(json.loads(path.read_text())) if path.exists() else 0

        def marked(name):
            """Whether `name`'s title carries the pin mark."""
            return re.search(re.escape(MARK) + r'\S*\s+' + re.escape(name), text()) is not None

        steady()
        first = order()
        assert not any(marked(n) for n in NAMES), f'a pin before any P:\n{text()}'
        # The last tile: every way right, then down.
        target = first[-1]
        for key in (RIGHT, RIGHT, DOWN, RIGHT, RIGHT):
            if focused() == target:
                break
            viewer.write(key)
            viewer.read(.2)
        settle(lambda: focused() == target, f'could not focus {target}')
        # The key Ctrl+P's pin row names, pressed as typed.
        viewer.write(b'\x10')
        settle(lambda: '/ ' in text(), 'Ctrl+P did not open the palette')
        viewer.write(b'pin')
        settle(lambda: 'Pin / unpin' in text(), 'the palette has no pin row')
        row = next(line for line in viewer.screen.display if 'Pin / unpin' in line)
        m = re.search(r'Pin / unpin selected session\s+(\S)\s+│', row)
        assert m, f'pin row: {row!r}'
        key = m.group(1)
        viewer.write(b'\x1b')
        settle(lambda: 'Pin / unpin' not in text(), 'Esc did not close the palette')
        settle(lambda: focused() == target, 'the palette moved the focus')
        viewer.write(key.encode())
        settle(lambda: 'Pinned' in text(), f'{key!r} (from the palette) said nothing')
        settle(lambda: order() and order()[0] == target, f'P did not bring {target} first: {order()}')
        settle(lambda: marked(target), f'{target} carries no pin mark')
        assert sum(marked(n) for n in NAMES) == 1, text()
        header = next(line for line in viewer.screen.display if target in line)
        assert RULE in header.split(target, 1)[1].split('│')[0], f'no pin rule:\n{text()}'
        settle(lambda: device_pins() == 1, 'the device did not keep the pin')
        # The focused tile's watch pushes fresh listings every few seconds: they carry
        # the pin too, so it stays (in 0.8.14's first cut it vanished here).
        end = time.monotonic() + 8
        while time.monotonic() < end:
            viewer.read(.1)
            assert marked(target), f'the pin went with a watched listing:\n{text()}'

        # Again, in a new viewer: the same pin.
        viewer.write(b'\x03')
        end = time.monotonic() + 5
        while viewer.proc.poll() is None and time.monotonic() < end:
            viewer.read(.05)
        viewer.close()
        viewer = start()
        steady()
        settle(lambda: marked(target) and order()[0] == target, f'the pin did not last:\n{order()}')

        # `P` again unpins.
        settle(lambda: focused() == target, 'the device did not open on its pinned tile')
        viewer.write(b'P')
        settle(lambda: 'Unpinned' in text(), 'second P did not unpin')
        settle(lambda: not marked(target), 'the mark stayed after unpinning')
        settle(lambda: device_pins() == 0, 'the device kept the pin after unpinning')
        print(f'PASS pin_keys_pty: {target} pinned first with {MARK}, kept across viewers, unpinned')
    finally:
        if viewer:
            viewer.close()
        result = env.cleanup()
        if result['remaining'] or result['orphans_ours_stray']:
            raise AssertionError(f'cleanup: {result}')


if __name__ == '__main__':
    main()
