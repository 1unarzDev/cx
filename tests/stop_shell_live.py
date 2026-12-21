#!/usr/bin/env python3
"""Exact shell-stop wire regression: private tmux socket, no services/real agents."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

binary = str(Path(sys.argv[1]).resolve())
checks = []
with tempfile.TemporaryDirectory(prefix='cx-stop-shell-', ignore_cleanup_errors=True) as temporary:
    home = Path(temporary)
    root = home / 'state/cx'
    root.mkdir(parents=True, mode=0o700)
    socket = root / 'managed.sock'
    env = dict(os.environ, XDG_STATE_HOME=str(home/'state'), SHELL='/bin/bash')
    env.pop('TMUX', None)
    boot = Path('/proc/sys/kernel/random/boot_id').read_text().strip()
    def tmux(*args, check=True):
        return subprocess.run(['tmux', '-f', '/dev/null', '-S', str(socket), *args], capture_output=True,
                              text=True, check=check, timeout=5)
    def create(label):
        name = 'cx-' + hashlib.sha256(label.encode()).hexdigest()
        tmux('new-session', '-d', '-s', name, '-c', str(home), '/bin/bash --noprofile --norc')
        pid = int(tmux('display-message', '-p', '-t', name, '#{pane_pid}').stdout.strip())
        created = tmux('display-message', '-p', '-t', name, '#{session_created}').stdout.strip()
        start = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[19]
        record = dict(id=name, name=label, directory=str(home), provider='shell', host='fixture',
                      account='fixture', pid=pid, started=created+':'+start, boot_id=boot,
                      external=False, socket=str(socket), launcher='/bin/bash', process=None)
        (root/(name+'.json')).write_text(json.dumps(record))
        return {k: record[k] for k in ('id', 'pid', 'started', 'boot_id')}
    def stop(args, overrides=None):
        request = json.dumps(dict(version=1, id='fixture-stop', op=dict(op='stop_session', args=args))).encode()
        wire = b'CX1 '+str(len(request)).encode()+b'\n'+request
        result = subprocess.run([binary, 'helper'], input=wire, env=dict(env, **(overrides or {})), capture_output=True, timeout=5)
        assert result.returncode == 0, result.stderr.decode()
        header, data = result.stdout.split(b'\n', 1)
        assert header == b'CX1 '+str(len(data)).encode(), result.stdout
        return json.loads(data)
    def alive(args):
        return tmux('has-session', '-t', '='+args['id'], check=False).returncode == 0
    try:
        victim = create('victim')
        guard = create('protected-equivalent')
        broken = home/'broken-tools'; broken.mkdir()
        launcher = broken/'tmux'
        launcher.write_text("#!/bin/sh\necho 'tmux: error while loading shared libraries: libfixture.so: cannot open shared object file: No such file or directory' >&2\nexit 127\n")
        launcher.chmod(0o700)
        response = stop(victim, dict(HOME=str(home), PATH=str(broken)+':'+env['PATH']))
        assert response['error'] and alive(victim) and alive(guard), response
        checks.append('tmux loader failure is an error, never already stopped')
        for field, value in [('id', '$0'), ('id', victim['id'][:12]), ('pid', victim['pid']+1),
                             ('started', victim['started']+'0'), ('boot_id', 'different-boot')]:
            bad = dict(victim, **{field:value})
            assert stop(bad)['error'] and alive(victim) and alive(guard)
        checks.append('external/prefix/pid/start/boot mismatches rejected without mutation')
        missing = dict(victim, id='cx-'+'f'*64)
        assert stop(missing)['error']
        checks.append('missing ownership record rejected')
        codex = home/'codex'
        shutil.copyfile('/bin/sleep', codex)
        codex.chmod(0o700)
        tmux('send-keys', '-t', victim['id'], str(codex)+' 20 &', 'Enter')
        deadline = time.monotonic()+3
        child = None
        while time.monotonic()<deadline:
            children = Path(f'/proc/{victim["pid"]}/task/{victim["pid"]}/children').read_text().split()
            for candidate in children:
                try:
                    if Path(f'/proc/{candidate}/exe').resolve() == codex:
                        child = int(candidate)
                        break
                except OSError:
                    pass
            if child:
                break
            time.sleep(.03)
        assert child, 'synthetic provider did not start'
        assert stop(victim)['error'] and alive(victim)
        checks.append('background provider takeover rejected')
        # Only our synthetic child is stopped, never a real agent.
        os.kill(child, 15)
        deadline = time.monotonic()+3
        while Path(f'/proc/{child}').exists() and time.monotonic()<deadline:
            time.sleep(.03)
        tmux('send-keys', '-t', victim['id'], str(codex)+' 20', 'Enter')
        deadline = time.monotonic()+3
        child = None
        while time.monotonic()<deadline:
            children = Path(f'/proc/{victim["pid"]}/task/{victim["pid"]}/children').read_text().split()
            for candidate in children:
                try:
                    if Path(f'/proc/{candidate}/exe').resolve() == codex:
                        child = int(candidate)
                        break
                except OSError:
                    pass
            if child:
                break
            time.sleep(.03)
        assert child, 'foreground synthetic provider did not start'
        assert stop(victim)['error'] and alive(victim)
        checks.append('foreground provider takeover rejected')
        os.kill(child, 15)
        deadline = time.monotonic()+3
        while Path(f'/proc/{child}').exists() and time.monotonic()<deadline:
            time.sleep(.03)
        result = stop(victim)
        assert result['result'] == {'status':'stopped', 'panes': 1, 'reaped': 0}, result
        assert not alive(victim) and alive(guard)
        assert stop(victim)['result'] == {'status':'already_stopped'}
        assert stop(dict(victim, boot_id='old-boot'))['error']
        checks.append('exact shell stopped, repeat reconciled, reboot retry rejected, peer preserved')
        # Tombstone must not authorize stopping a reused name/new process.
        tmux('new-session', '-d', '-s', victim['id'], '/bin/bash --noprofile --norc')
        assert stop(victim)['error'] and alive(victim)
        checks.append('reused session name with changed runtime rejected')
        # A split session stops whole, and so does a descendant that left its
        # session and ignores SIGHUP and SIGTERM (SIGKILL after 3 s).
        multi = create('multi')
        pidfile = home/'escapee.pid'
        spawn = home/'spawn.sh'
        spawn.write_text("setsid sh -c 'trap \"\" HUP TERM; echo $$ >%s; exec sleep 61' &\n"
                         "exec /bin/bash --noprofile --norc\n" % pidfile)
        tmux('split-window', '-d', '-t', multi['id'], f'sh {spawn}')
        deadline = time.monotonic()+3
        while not (pidfile.exists() and pidfile.read_text().strip()) and time.monotonic()<deadline:
            time.sleep(.03)
        escapee = int(pidfile.read_text())
        assert Path(f'/proc/{escapee}/stat').read_text().rsplit(')', 1)[1].split()[3] == str(escapee)
        # An older viewer (no all_panes) never confirmed the other panes: refused.
        assert stop(multi)['error'] and alive(multi)
        started = time.monotonic()
        result = stop(dict(multi, all_panes=True))
        assert result['error'] is None and result['result']['panes'] == 2 and result['result']['reaped'] >= 1, result
        assert not alive(multi) and alive(guard)
        state = lambda: Path(f'/proc/{escapee}/stat').read_text().rsplit(')', 1)[1].split()[0]
        try:
            assert state() == 'Z', state()
        except FileNotFoundError:
            pass
        assert time.monotonic()-started < 6
        checks.append('split session refused for older viewers, stopped whole with all_panes; its setsid, SIGHUP/SIGTERM-ignoring descendant was killed')
    finally:
        tmux('kill-server', check=False)
print(json.dumps(dict(result='PASS', checks=checks, backend='private tmux socket + helper protocol', binary=binary)))
