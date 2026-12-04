#!/usr/bin/env python3
"""Session rename through the real framed helper (v0.8.0, `session-rename-v1`).

usage: tests/isolate.sh python tests/session_rename_live.py BINARY

A private HOME and managed tmux server (perf_harness.Env, killed in `finally`):
  1. The helper advertises session-rename-v1.
  2. A shell session renamed: the listing names it, `named` is set, and its status
     line's @cx_title follows at once.
  3. A hostile name loses its control, bidi and `#` characters and is capped.
  4. A stale runtime (another tmux generation) is refused and changes nothing.
  5. An empty rename (`name: null`) gives the session its automatic name back.
"""
import json, pathlib, subprocess, sys, tempfile, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import pty_lib  # noqa: E402

pty_lib.isolate()
import perf_harness as ph  # noqa: E402


def main():
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    env = ph.Env(binary)
    checks = []
    try:
        sock = str(env.state / 'managed.sock')

        def request(op, args=None):
            body = dict(op=op) if args is None else dict(op=op, args=args)
            data = json.dumps(dict(version=1, id='rename-fixture', op=body)).encode()
            env.owned_pids()
            r = subprocess.run([binary, 'helper'], input=b'CX1 %d\n' % len(data) + data,
                               env=env.env, capture_output=True, timeout=30)
            assert r.returncode == 0, r.stderr[-400:]
            header, payload = r.stdout.split(b'\n', 1)
            assert header == b'CX1 %d' % len(payload), header
            return json.loads(payload)

        info = request('info')
        assert 'session-rename-v1' in info['result']['capabilities'], info
        checks.append('helper advertises session-rename-v1')

        work = tempfile.mkdtemp(dir=env.root)
        made = request('create', dict(key='rename-fixture', directory=work, provider='shell',
                                      name='', resume=False, resume_pick=False))
        assert made['error'] is None, made['error']
        sid = made['result']['id']

        def listed():
            end = time.monotonic() + 10
            while time.monotonic() < end:
                found = [s for s in request('sessions')['result'] if s['id'] == sid]
                if found and found[0].get('started') and 'unknown' not in found[0]['started']:
                    return found[0]
                time.sleep(.2)
            raise AssertionError('session never listed with a runtime identity')

        def title():
            tid = subprocess.run(['tmux', '-S', sock, 'list-sessions', '-F',
                                  '#{session_name} #{session_id}'], env=env.env,
                                 capture_output=True, text=True).stdout.split('\n')
            target = next(l.split()[1] for l in tid if l.startswith(sid + ' '))
            return subprocess.run(['tmux', '-S', sock, 'show-options', '-v', '-t', target, '@cx_title'],
                                  env=env.env, capture_output=True, text=True).stdout.strip()

        s = listed()
        original = s['name']

        def rename(name, session=None):
            session = session or listed()
            return request('rename_session', dict(id=session['id'], pid=session['pid'],
                                                  started=session['started'],
                                                  boot_id=session['boot_id'], name=name))

        done = rename('deploy watcher')
        assert done['error'] is None, done['error']
        assert done['result'] == dict(name='deploy watcher', named=True), done
        s = listed()
        assert s['name'] == 'deploy watcher' and s.get('named') is True, s
        assert title() == 'deploy watcher', title()
        checks.append('rename shows in the listing and the status line at once')

        hostile = 'a\x1b[31mb#{pane_pid}‮c' + 'x' * 200
        done = rename(hostile)
        assert done['error'] is None, done['error']
        name = done['result']['name']
        assert '\x1b' not in name and '#' not in name and '‮' not in name, name
        assert len(name) <= 64 and name.startswith('a[31mb{pane_pid}c'), name
        checks.append('control, bidi and # characters stripped; capped at 64')

        stale = dict(listed())
        created, pane = stale['started'].split(':', 1)
        stale['started'] = f'{int(created) - 1}:{pane}'
        refused = rename('stolen', stale)
        assert refused['error'] and 'identity changed' in refused['error'], refused
        assert listed()['name'] == name
        checks.append('a stale runtime is refused and changes nothing')

        done = rename(None)
        assert done['error'] is None and done['result']['named'] is False, done
        s = listed()
        assert s['name'] == original and not s.get('named'), (s['name'], original)
        assert title() == original, title()
        checks.append('an empty rename gives the automatic name back')
        print(json.dumps({'result': 'PASS', 'checks': checks}))
    finally:
        result = env.cleanup()
        if result['remaining'] or result['orphans_ours_stray']:
            raise AssertionError(f'cleanup: {result}')


if __name__ == '__main__':
    main()
