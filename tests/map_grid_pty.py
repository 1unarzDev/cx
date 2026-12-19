#!/usr/bin/env python3
"""The map's nodes and a device's tiles are walked by place, and a tap focuses a tile
(v0.2.2).

usage: map_grid_pty.py BINARY

A private HOME: this device (`home`) with six managed shells and four devices that never
answer (`.invalid` targets: north, east, south, west), on a 190x50 PTY.
  * The device picker's map (`H`, from this device's screen, where cx opens; focused
    on `home`): Right reaches a node right of home, Left
    returns to home, Left again a node left of it, Right home again. From home, each
    arrow (once and twice) lands within ±80° of its direction (±45° first) and the opposite arrows
    walk back to home. The vitals strip names the selected node.
  * A device's grid (its letter): six tiles in a 3x2 grid. Right/Left/Down/Up and
    `l h j k` move the `▌` focus one tile the way they point; Up from the top row and
    Down from the bottom row stay put, in the tiles (v0.8.1: arrows never change panel);
    Ctrl+j (0x0a, raw) focuses LINKS, Ctrl+k (0x0b) and Tab return to the tiles.
  * LINKS: Enter opens the selected device's screen and Esc comes back; Left/Right
    select another device (Esc, Tab, an arrow, Enter is no double Esc).
  * A tap on a tile focuses it (and attaches nothing).
On v0.2.1 a device's arrows stepped along the order (Down from a top tile reached the
next tile in the row), Tab stepped tiles, and LINKS was no zone.
"""
import json, pathlib, re, subprocess, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import perf_harness as ph  # noqa: E402
import pty_lib  # noqa: E402

COLS, ROWS = 190, 50
NAMES = ['north', 'east', 'south', 'west']
UP, DOWN, RIGHT, LEFT = b'\x1b[A', b'\x1b[B', b'\x1b[C', b'\x1b[D'


def main():
    pty_lib.isolate()
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    env = ph.Env(binary)
    viewer = None
    try:
        (env.state / 'devices.json').write_text(json.dumps(
            [{'id': 'local', 'name': 'home', 'target': None, 'account': 'me', 'host': 'home',
              'status': 'local', 'observed_at': 0}]
            + [{'id': n, 'name': n, 'target': f'{n}.invalid', 'account': 'robot', 'host': n,
                'status': 'unknown', 'observed_at': 0} for n in NAMES]))
        sock = str(env.state / 'managed.sock')
        for i in range(6):
            folder = env.root / f'w{i}'
            folder.mkdir()
            made = env.cx('new', '--directory', str(folder), '--name', f'tile-{i}', '--key', f'tile-{i}')
            assert made.returncode == 0, f'cx new tile-{i} failed'
        viewer = pty_lib.Pty([binary], env.env, env.root, COLS, ROWS)
        text = lambda: '\n'.join(viewer.screen.display)  # noqa: E731

        def settle(until, what, limit=5.0):
            end = time.monotonic() + limit
            while not until():
                assert time.monotonic() < end, f'{what}:\n{text()}'
                assert viewer.proc.poll() is None, f'viewer exited {viewer.proc.returncode}:\n{text()}'
                viewer.read(.03)
            viewer.read(.05)

        def quiet(gap=.3, limit=4.0):
            """Read until the screen has been still for `gap` (a loaded host can take
            longer than a fixed wait to draw the frame a key caused)."""
            end, last = time.monotonic() + limit, time.monotonic()
            while time.monotonic() < end and time.monotonic() - last < gap:
                if viewer.read(.03):
                    last = time.monotonic()

        def press(keys, until, what):
            viewer.write(keys)
            settle(until, what)

        # ---------------------------------------------------------------- the map
        def picked():
            """The node the vitals strip names (`  name  this device` / `  name  no route`,
            its keycap first when its letter is not in its name: `  b east  no route`)."""
            for line in viewer.screen.display:
                m = re.match(r'  (?:\w )?(home|north|east|south|west)  ', line)
                if m:
                    return m.group(1)
            return None

        def where(name):
            """(row, column) of a node's name on the map."""
            # (Above the vitals strip: the picker centres its map in the rows over it.)
            strip = next((y for y, line in enumerate(viewer.screen.display)
                          if re.match(r'  (?:\w )?(home|north|east|south|west)  ', line)), 20)
            for y, line in enumerate(viewer.screen.display[:strip]):
                if y == 0:
                    continue  # (the top bar)
                m = re.search(rf'(?<![\w@]){name}(?![\w@])', line)
                if m:
                    return y, m.start()
            raise AssertionError(f'{name} is not on the map:\n{text()}')

        settle(lambda: 'tile-5' in text(), "this device's screen never drew its tiles", 15)
        # (The picker's own title: a device screen also shows `  home  ` and the names.)
        press(b'H', lambda: 'cx › network' in viewer.screen.display[0]
              and all(n in text() for n in NAMES) and picked() == 'home',
              'the device picker never drew its map')
        home = where('home')
        steps = 0
        for key, side, back in [(RIGHT, lambda p: p[1] > home[1], LEFT),
                                (LEFT, lambda p: p[1] < home[1], RIGHT)]:
            press(key, lambda: picked() != 'home', f'{key!r} left home nowhere')
            node = picked()
            assert side(where(node)), f'{key!r} reached {node} at {where(node)}, home at {home}'
            press(back, lambda: picked() == 'home', f'{back!r} did not return from {node} to home')
            steps += 2
        # Every arrow from home lands within its ±63° cone and the opposite arrow comes
        # back; a run (two of a kind) is undone by the opposite run.
        def cone(a, b, key):
            dx = 2 * (b[1] - a[1])  # a cell is about twice as tall as wide
            dy = 4 * (b[0] - a[0])
            along, side = {UP: (-dy, dx), DOWN: (dy, dx), LEFT: (-dx, dy), RIGHT: (dx, dy)}[key]
            # The nebula's moves (views/mission/spatial.rs): ±45°, widened to ±80° only
            # when that cone is empty, so a sparse map has no dead end.
            return along > 0 and abs(side) <= 5.67 * along
        back = {UP: DOWN, DOWN: UP, LEFT: RIGHT, RIGHT: LEFT}
        for key in (UP, DOWN, LEFT, RIGHT):
            path = ['home']
            for _ in range(2):
                before = picked()
                viewer.write(key)
                quiet()
                if 'cx › sessions' in text():  # Down past the map: the tiles; Up returns
                    press(UP, lambda: 'cx › network' in text(), 'Up from the tiles did not reach the map')
                    break
                if picked() in (before, None):
                    break
                assert cone(where(before), where(picked()), key), \
                    f'{key!r} from {before} at {where(before)} reached {picked()} at {where(picked())}'
                path.append(picked())
                steps += 1
            while len(path) > 1:
                gone = path.pop()
                press(back[key], lambda: picked() == path[-1],
                      f'{back[key]!r} from {gone} did not return to {path[-1]}')
                steps += 1
        assert picked() == 'home'

        # -------------------------------------------------------- a device's grid
        letter = re.search(r'\s(\w)\s+then', text())
        # (The picker's letter opens the device, as the hub's did.)
        assert letter, f'no device letter on the vitals strip:\n{text()}'
        # (Its map has no `LINKS` label until Tab gives it the keys.)
        press(letter.group(1).encode(), lambda: '▌SESSIONS' in text() and 'cx › network' not in text(),
              'the device did not open with its tiles focused')

        def focused():
            """(name, row, col) of the tile under the `▌` focus bar."""
            for y, line in enumerate(viewer.screen.display):
                at = line.find('▌')
                if at < 0:
                    continue
                m = re.search(r'tile-\d', line[at:].split('│')[0])
                if m:
                    return m.group(0), y, at
            return None

        def tile_at(name):
            for y, line in enumerate(viewer.screen.display):
                at = line.find(name)
                if at >= 0:
                    return y, at
            raise AssertionError(f'{name} not drawn:\n{text()}')

        settle(focused, 'no focused tile')
        start = focused()
        assert start[2] < 4, f'the first tile is not top left: {start}'
        moves = 0
        for key, ok in [(RIGHT, lambda a, b: b[1] == a[1] and b[2] > a[2]),
                        (DOWN, lambda a, b: b[1] > a[1] and b[2] == a[2]),
                        (LEFT, lambda a, b: b[1] == a[1] and b[2] < a[2]),
                        (UP, lambda a, b: b[1] < a[1] and b[2] == a[2]),
                        (b'l', lambda a, b: b[1] == a[1] and b[2] > a[2]),
                        (b'j', lambda a, b: b[1] > a[1] and b[2] == a[2]),
                        (b'h', lambda a, b: b[1] == a[1] and b[2] < a[2]),
                        (b'k', lambda a, b: b[1] < a[1] and b[2] == a[2])]:
            before = focused()
            press(key, lambda: focused() != before, f'{key!r} did not move from {before}')
            after = focused()
            assert ok(before, after), f'{key!r}: {before} -> {after}\n{text()}'
            moves += 1
        # Up from the top row stays put, in the tiles.
        before = focused()
        viewer.write(UP)
        quiet()
        assert focused() == before and '▌SESSIONS' in text(), f'Up from the top row moved: {focused()}'
        # Down from the bottom row stays in the tiles; Ctrl+j: LINKS; Ctrl+k: back, on
        # the same tile; Tab goes round the same way.
        press(DOWN, lambda: focused() != before, 'Down did not reach the bottom row')
        bottom = focused()
        viewer.write(DOWN)
        quiet()
        assert focused() == bottom and '▌SESSIONS' in text(), f'Down from the bottom row moved:\n{text()}'
        press(b'\x0a', lambda: '▌LINKS' in text(), 'Ctrl+j did not focus LINKS')
        press(b'\x0b', lambda: '▌SESSIONS' in text(), 'Ctrl+k did not return to the tiles')
        assert focused() == bottom, f'Ctrl+k did not come back to {bottom}: {focused()}'
        press(b'\t', lambda: '▌LINKS' in text(), 'Tab did not focus LINKS')
        press(b'\t', lambda: '▌SESSIONS' in text(), 'Tab did not return to the tiles')
        press(b'\t', lambda: '▌LINKS' in text(), 'Tab did not focus LINKS')

        # LINKS: Enter opens the selected device's screen (v0.7.0; its link's editor is
        # `e` and its letter); Esc comes home. Another arrow, another device.
        def opened():
            m = re.search(r'cx ›\s+\S\s+(north|east|south|west)\b', viewer.screen.display[0])
            return m and m.group(1)
        def home_again():
            return re.search(r'cx ›\s+\S\s+home\b', viewer.screen.display[0])
        press(b'\r', opened, 'Enter on LINKS did not open its device')
        targets = {opened()}
        press(b'\x1b', home_again, 'Esc did not come back to this device')
        for key in (LEFT, RIGHT, RIGHT):
            press(b'\t', lambda: '▌LINKS' in text(), 'Tab did not focus LINKS')
            viewer.write(key)
            quiet()
            assert '▌LINKS' in text(), f'{key!r} left LINKS:\n{text()}'
            press(b'\r', opened, 'Enter on LINKS did not open its device')
            targets.add(opened())
            press(b'\x1b', home_again, 'Esc did not come back to this device')
        assert len(targets) >= 2, f'the arrows never selected another device: {targets}'
        settle(lambda: '▌SESSIONS' in text(), 'the tiles lost their focus')

        # A tap focuses the tile it lands on, and attaches nothing.
        def attached():
            out = subprocess.run(['tmux', '-S', sock, 'list-clients', '-F', '#{client_control_mode}'],
                                 env=env.env, capture_output=True, text=True).stdout
            return out.split().count('0')
        current = focused()[0]
        other = next(f'tile-{i}' for i in (4, 5, 1, 2) if f'tile-{i}' != current)
        y, x = tile_at(other)
        y += 3  # inside the screen, below the title
        viewer.write(f'\x1b[<0;{x + 1};{y + 1}M\x1b[<0;{x + 1};{y + 1}m'.encode())
        settle(lambda: focused() and focused()[0] == other, f'a tap on {other} did not focus it')
        viewer.read(.5)
        assert not attached(), 'a first tap attached'
        print(f'PASS map_grid_pty: {steps} map moves, {moves} grid moves, LINKS {sorted(targets)}, tap')
    finally:
        if viewer:
            viewer.close()
        result = env.cleanup()
        if result['remaining'] or result['orphans_ours_stray']:
            raise AssertionError(f'cleanup: {result}')


if __name__ == '__main__':
    main()
