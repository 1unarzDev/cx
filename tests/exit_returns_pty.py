#!/usr/bin/env python3
"""Every way into a session ends on cx's device screen (v0.8.0).

usage: tests/isolate.sh python tests/exit_returns_pty.py BINARY

A private HOME inside private namespaces (pty_lib.isolate), a fake `claude` on PATH that
quits on `q`, viewers on 120x36 PTYs.
  1. From cx: Enter on a shell tile, `exit` in it: no tmux client, cx's device screen,
     `‹name› ended`, the tile gone.
  2. `cx shell`, then `exit`: cx opens on the device's screen saying it ended (it used to
     drop back to the shell); Ctrl+C then leaves with status 0.
  3. `cx claude`, then `q` (the agent quits with status 0): the same.
  4. `cx shell`, then Ctrl+\\: cx opens with that session's tile selected (Enter attaches
     to it again, with two sessions listed), the session runs.
  5. `cx shell --no-ui`, then `exit`: back to the shell (status 0), no cx screen.
"""
import json, pathlib, subprocess, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import pty_lib  # noqa: E402

pty_lib.isolate()
import perf_harness as ph  # noqa: E402

COLS, ROWS = 120, 36


def main():
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    env = ph.Env(binary)
    ptys = []
    try:
        env.env['CX_REDUCED_MOTION'] = '1'
        fake = env.root / 'fakebin'
        fake.mkdir()
        (fake / 'claude').write_text(
            '#!/bin/sh\n[ "$1" = --version ] && { echo "1.0.0 (Claude Code)"; exit 0; }\n'
            'echo "FAKE-CLAUDE ready: q quits"\nwhile read -r line; do [ "$line" = q ] && exit 0; done\n')
        (fake / 'claude').chmod(0o755)
        env.env['PATH'] = f"{fake}:{env.env.get('PATH', '/usr/bin:/bin')}"
        local = dict(id='local', name='thistledown', target=None, account='fx', host='thistledown',
                     status='unknown', observed_at=0)
        (env.state / 'devices.json').write_text(json.dumps([local]))
        sock = str(env.state / 'managed.sock')

        def clients():
            out = subprocess.run(['tmux', '-S', sock, 'list-clients', '-F', '#{client_control_mode}'],
                                 env=env.env, capture_output=True, text=True).stdout
            return out.split().count('0')

        def sessions():
            return json.loads(env.cx('sessions').stdout or b'[]')

        def run(argv):
            p = pty_lib.Pty(argv, env.env, env.root, COLS, ROWS)
            ptys.append(p)
            return p

        def text(p):
            return '\n'.join(p.screen.display)

        def settle(p, until, what, limit=10.0):
            end = time.monotonic() + limit
            while not until():
                assert time.monotonic() < end, f'{what}:\n{text(p)}'
                p.read(.05)
            p.read(.05)

        def device_screen(p):
            top = p.screen.display[0]
            return 'cx ›' in top and not ph.on_hub(top)

        def prompt(p):
            # bash's prompt ends `$ `; the pane starts as `exec env … bash -l`.
            return any(line.rstrip().endswith('$') for line in p.screen.display)

        def leave(p):
            p.write(b'\x03')
            try:
                p.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
            return p.proc.poll()

        # 1. From cx: `exit` in the attached shell.
        made = env.cx('new', '--directory', str(env.root), '--name', 'ret-ui', '--key', 'ret-ui')
        assert made.returncode == 0, made.stderr[-400:]
        v = run([binary])
        settle(v, lambda: 'cx ›' in text(v), 'viewer never drew', 15)
        settle(v, lambda: device_screen(v) and 'ret-ui' in text(v), "the device's screen", 15)
        v.write(b'\r')
        settle(v, lambda: clients() == 1, 'Enter did not attach')
        settle(v, lambda: prompt(v), 'no shell prompt in the attached session')
        v.write(b'exit\r')
        settle(v, lambda: clients() == 0 and device_screen(v), 'exit did not return to the device screen')
        settle(v, lambda: 'ret-ui ended' in text(v), 'no "ended" notice after exit')
        assert 'Returned from' not in text(v), text(v)
        assert leave(v) == 0
        checks = ['exit inside cx returns to the device screen, saying it ended']

        # 2. `cx shell`, then `exit`.
        p = run([binary, 'shell'])
        settle(p, lambda: clients() == 1 and prompt(p), 'cx shell did not attach', 15)
        p.write(b'exit\r')
        settle(p, lambda: device_screen(p), 'cx shell: exit did not open cx', 15)
        settle(p, lambda: 'ended' in text(p), 'cx shell: no "ended" notice')
        assert p.proc.poll() is None, 'cx shell exited instead of opening cx'
        assert leave(p) == 0
        checks.append('cx shell then exit opens cx on the device screen')

        # 3. `cx claude`, then the agent quits.
        p = run([binary, 'claude'])
        settle(p, lambda: 'FAKE-CLAUDE ready' in text(p), 'cx claude did not attach', 15)
        p.write(b'q\r')
        settle(p, lambda: device_screen(p), 'cx claude: quitting did not open cx', 15)
        settle(p, lambda: 'ended' in text(p), 'cx claude: no "ended" notice')
        assert leave(p) == 0
        checks.append('cx claude then quitting the agent opens cx on the device screen')

        # 4. `cx shell`, then Ctrl+\\.
        before = {s['id'] for s in sessions()}
        p = run([binary, 'shell'])
        settle(p, lambda: clients() == 1 and prompt(p), 'cx shell did not attach (detach case)', 15)
        p.write(b'\x1c')
        settle(p, lambda: device_screen(p) and clients() == 0, 'Ctrl+\\ did not open cx', 15)
        new = [s for s in sessions() if s['id'] not in before]
        assert len(new) == 1, new
        assert ' ended' not in text(p), text(p)
        assert leave(p) == 0
        checks.append('cx shell then Ctrl+\\ opens cx with the session listed, still running')

        #    Its tile is selected: Enter there attaches to it again, whichever of two it was
        #    (with one session, or only the first of two, any default would pass).
        made = env.cx('new', '--directory', str(env.root), '--name', 'ret-two', '--key', 'ret-two')
        assert made.returncode == 0, made.stderr[-400:]
        both = [s['id'] for s in sessions() if s['id'] not in before]
        assert len(both) == 2, both

        def attached():
            out = subprocess.run(['tmux', '-S', sock, 'list-clients', '-F',
                                  '#{client_control_mode} #{session_name}'],
                                 env=env.env, capture_output=True, text=True).stdout
            return [line[2:] for line in out.splitlines() if line.startswith('0 ')]

        for sid in both:
            p = run([binary, 'attach', sid])
            settle(p, lambda: attached() == [sid], 'cx attach did not attach', 15)
            settle(p, lambda: prompt(p), 'no shell prompt after cx attach')
            p.write(b'\x1c')
            settle(p, lambda: device_screen(p) and not attached(), 'Ctrl+\\ did not open cx', 15)
            p.write(b'\r')
            settle(p, attached, 'Enter on the returned-to device screen did not attach')
            assert attached() == [sid], f'the detached session was not selected: {attached()} not {sid}'
            p.write(b'\x1c')
            settle(p, lambda: device_screen(p) and not attached(), 'the second Ctrl+\\ did not return')
            assert leave(p) == 0
        checks.append('after a detach the session left is selected, first of two or last')

        # 5. `--no-ui`: back to the shell, as before.
        p = run([binary, 'shell', '--no-ui'])
        settle(p, lambda: clients() == 1 and prompt(p), 'cx shell --no-ui did not attach', 15)
        p.write(b'exit\r')
        end = time.monotonic() + 10
        while p.proc.poll() is None and time.monotonic() < end:
            p.read(.05)
        assert p.proc.poll() == 0, f'--no-ui: {p.proc.poll()}:\n{text(p)}'
        checks.append('cx shell --no-ui returns to the shell')
        print(json.dumps({'result': 'PASS', 'checks': checks}))
    finally:
        for p in ptys:
            if p.proc.poll() is None:
                p.proc.kill()
            p.close()
        result = env.cleanup()
        if result['remaining'] or result['orphans_ours_stray']:
            raise AssertionError(f'cleanup: {result}')


if __name__ == '__main__':
    main()
