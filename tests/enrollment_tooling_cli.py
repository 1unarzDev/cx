#!/usr/bin/env python3
"""Actual add command: platform gate, helper provisioning, tool refusal and retry safety,
Ubuntu's group-writable ~/.local repaired, and refusals shown with their reason and path.
SSH is a bounded local fixture; no live host, trust or network configuration changes.
"""
import fcntl, os, pathlib, shutil, subprocess, sys, tempfile, json
binary = str(pathlib.Path(sys.argv[1]).resolve())
base = pathlib.Path.home()/'.cache'
base.mkdir(exist_ok=True)
SAFE = ('group-writable',)
REFUSED = ('writable-home', 'linked-local', 'linked-helper', 'busy')
for scenario in ('unsupported', 'existing', 'broken', 'missing-offline', *SAFE, *REFUSED, 'no-ssh'):
    with tempfile.TemporaryDirectory(prefix='cx-tooling-cli-', dir=base, ignore_cleanup_errors=True) as tmp:
        root = pathlib.Path(tmp); home = root/'home'; home.mkdir(mode=0o700); (root/'s').mkdir(mode=0o700)
        tools = root/'tools'; tools.mkdir()
        for name in ('id','mkdir','ip','flock','stat','timeout','mktemp','cat','chmod','mv','rm','sh'):
            (tools/name).symlink_to(shutil.which(name))
        ssh = tools/'ssh'
        ssh.write_text(f'''#!{sys.executable}
import os, pathlib, subprocess, sys
command = sys.argv[-1]
if "cx update" in command:
    pathlib.Path(os.environ["HOME"], "unexpected-update").touch()
    sys.exit(1)
if command == 'uname -sm; id -un':
    print('Darwin arm64' if os.environ['CX_ENROLL_FIXTURE']=='unsupported' else 'Linux '+os.uname().machine)
    print('fixture')
    sys.stderr.write('motd: \\x1b[31mnot cx\\n')
    if os.environ['CX_ENROLL_FIXTURE']=='no-ssh':
        sys.stderr.write('fixture@example.test: \\x1b[31mPermission denied (publickey).\\n')
        sys.exit(255)
    sys.exit(0)
# (Another account: a device that says it is this one itself is not added.)
sys.exit(subprocess.call(['/bin/sh','-c',command], env=dict(os.environ, USER='fixture')))
'''); ssh.chmod(0o700)
        local = home/'.local'
        if scenario in SAFE:
            # Ubuntu's default umask 002.
            for directory in (local, local/'bin', local/'state', local/'state/cx'):
                directory.mkdir(); directory.chmod(0o775)
        elif scenario=='writable-home': home.chmod(0o770)
        elif scenario=='linked-local':
            (root/'elsewhere').mkdir(); local.symlink_to(root/'elsewhere')
        elif scenario=='linked-helper':
            (local/'bin').mkdir(parents=True); (local/'bin/cx').symlink_to(root/'elsewhere')
        elif scenario=='busy':
            (local/'state/cx').mkdir(parents=True)
            held = (local/'state/cx/maintenance.lock').open('a'); fcntl.flock(held, fcntl.LOCK_EX)
        if scenario in ('existing','broken',*SAFE,*REFUSED):
            tmux = tools/'tmux'
            tmux.write_text('#!/bin/sh\n'+('exit 1\n' if scenario=='broken' else 'printf "tmux fixture\\n"\n'))
            tmux.chmod(0o700); preserved = tmux.read_bytes()
        env = dict(os.environ, HOME=str(home), XDG_STATE_HOME=str(root/'s'), PATH=str(tools),
            CX_ENROLL_FIXTURE=scenario, HTTPS_PROXY='http://127.0.0.1:9')
        result = subprocess.run([binary,'add','fixture@example.test'], env=env, capture_output=True, timeout=20)
        assert not (home/'unexpected-update').exists(), 'newly installed helper started a redundant updater'
        helper = home/'.local/bin/cx'
        shown = (result.stdout+result.stderr).decode()
        assert 'motd' not in shown and '\x1b' not in shown, 'remote noise shown: '+shown
        if scenario!='unsupported': assert 'Broken pipe' not in shown, shown
        if scenario=='unsupported':
            assert result.returncode!=0 and b'Linux x86_64 or ARM64' in result.stderr, (result.returncode, result.stderr)
            assert not helper.exists(), 'unsupported host installed a helper'
        elif scenario=='no-ssh':
            assert result.returncode!=0 and 'Permission denied (publickey)' in shown, shown
        elif scenario in SAFE:
            assert result.returncode==0, shown
            assert all(directory.stat().st_mode & 0o777 in (0o755, 0o700)
                       for directory in (local, local/'bin', local/'state', local/'state/cx'))
            note, = [line for line in shown.splitlines() if 'removed write permission' in line]
            assert '~/.local ~/.local/bin ~/.local/state ~/.local/state/cx' in note, note
        elif scenario in REFUSED:
            path, fix = {'writable-home': (home, f'chmod go-w {home}'), 'linked-local': (local, 'symbolic link'),
                         'linked-helper': (helper, 'symbolic link'),
                         'busy': (local/'state/cx/maintenance.lock', 'try again')}[scenario]
            assert result.returncode!=0 and str(path) in shown and fix in shown, shown
            assert not (root/'s/cx/devices.json').exists(), 'refused host saved'
            assert scenario!='writable-home' or home.stat().st_mode & 0o777 == 0o770, 'home changed'
        elif scenario=='existing':
            assert result.returncode==0, result.stderr.decode()
            assert helper.exists() and tmux.read_bytes()==preserved
        else:
            assert result.returncode!=0 and helper.exists()
            assert b'tmux' in result.stderr
            if scenario=='broken': assert tmux.read_bytes()==preserved
            assert not (root/'s/cx/devices.json').exists(), 'incomplete host saved as ready'
        print(json.dumps(dict(scenario=scenario,result='PASS')))
