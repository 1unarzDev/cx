#!/usr/bin/env python3
"""Pins are the device's (`pins-v1`): a pin made on one viewer shows on another, and an
older device keeps today's viewer-local pins, saying so.

usage: pins_shared_ssh.py BINARY [--old OLD_CX] [--capture DIR]

Run it inside tests/isolate.sh (pty_lib.isolate()). Two viewer HOMEs and a device HOME,
all this OS account and each private (HOME, XDG_STATE_HOME, TMUX_TMPDIR), as
compat_021.py: the device's helper is `<device HOME>/.local/bin/cx`, reached through a
private sshd on 127.0.0.1 with cx's managed peer keys; an ssh wrapper sets the port and
runs only cx's own fixed helper invocations under the device's environment.

  1  Viewer A opens the device (`z`), focuses `orch` and presses `P`: the tile wears
     `✦1`, the device's device-pins.json holds one pin. Viewer B (its own state, no pin
     of its own) opens the device: `orch` wears `✦1` there too. B presses `P`: the pin
     is gone from the device, and from A when it opens again.
  2  (--old) The device's helper is swapped for OLD (no `pins-v1`): the old helper
     refuses `pin_set` explicitly. Viewer A pins `work`: `Pinned here only`, the tile
     says `pinned here only`, the device keeps nothing and no error shows.
     The helper is swapped back: A's next run moves its pin to the device once, and B
     sees it.
  3  Shared pins follow handoffs. A pins `orch` (made before its handoff); inside
     `orch` on the device, `cx shell --detach --replace` hands it off to B. The device's
     next listing moves the pin to B, once: device-pins.json holds B's key and no
     longer A's; viewer B shows the pin on the successor (`orch ²`) only, and viewer A
     too (no second pin, A's tile unpinned). A pin then made on the handed-off A stays
     on A through later listings, and B keeps its own.
Prints one JSON line with the evidence.
"""
import json, os, pathlib, pwd, re, shlex, shutil, socket, subprocess, sys, tempfile, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import pty_lib  # noqa: E402

args = sys.argv[1:]
NEW = str(pathlib.Path(args[0]).resolve())
OLD = str(pathlib.Path(args[args.index('--old') + 1]).resolve()) if '--old' in args else None
# (--capture: PNG and text of the viewers' screens at each step, for review.)
CAPTURE = pathlib.Path(args[args.index('--capture') + 1]) if '--capture' in args else None
account = pwd.getpwuid(os.getuid()).pw_name
ssh = shutil.which('ssh')
sshd = shutil.which('sshd') or '/usr/sbin/sshd'
machine = pathlib.Path('/etc/machine-id').read_text().strip()
MARK, NAMES = '✦', ('orch', 'work')
RIGHT, LEFT = b'\x1b[C', b'\x1b[D'


def version(binary):
    return subprocess.run([binary, '--version'], capture_output=True, text=True).stdout.split()[-1]


def main():
    pty_lib.isolate()
    tmp = tempfile.TemporaryDirectory(prefix='cx-pin-', dir='/tmp', ignore_cleanup_errors=True)
    root = pathlib.Path(tmp.name)
    root.chmod(0o700)
    viewers = {'a': root / 'va', 'b': root / 'vb'}
    device = root / 'd'
    for home in (*viewers.values(), device):
        (home / '.ssh').mkdir(parents=True, mode=0o700)
        (home / 'state/cx').mkdir(parents=True, mode=0o700)
        (home / 'tmux').mkdir(mode=0o700)
        (home / '.local/bin').mkdir(parents=True)
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        port = s.getsockname()[1]
    subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(root / 'host')],
                   check=True, timeout=10)
    (root / 'host.pub').chmod(0o644)
    host_key = ' '.join((root / 'host.pub').read_text().split()[:2])
    base = {k: v for k, v in os.environ.items()
            if k not in ('SSH_AUTH_SOCK', 'SSH_AGENT_PID', 'TMUX', 'TMUX_PANE', 'NO_COLOR', 'CX_ASCII')}

    def env_of(home, **extra):
        return dict(base, HOME=str(home), XDG_STATE_HOME=str(home / 'state'),
                    TMUX_TMPDIR=str(home / 'tmux'), USER=account, SHELL='/bin/bash',
                    TERM='xterm-256color', HISTFILE='/dev/null', CX_THEME='dark',
                    CX_REDUCED_MOTION='1', HTTPS_PROXY='http://127.0.0.1:9', **extra)
    dev_env = env_of(device)
    remote_cx = ' '.join(['env'] + [f'{k}={shlex.quote(dev_env[k])}' for k in
                                    ('HOME', 'XDG_STATE_HOME', 'TMUX_TMPDIR', 'USER', 'SHELL')]
                         + [shlex.quote(str(device / '.local/bin/cx'))])
    tools = root / 'tools'
    tools.mkdir()
    (tools / 'ssh').write_text(f'''#!{sys.executable} -I
import os,sys
args=sys.argv[1:]
assert 'ForwardAgent=no' in args and 'IdentitiesOnly=yes' in args, args
args[args.index('Port=22')]='Port={port}'
if '-F' not in args:args=['-F','/dev/null']+args
if not ('-N' in args or '-O' in args or '-G' in args):
    # Only cx's own fixed helper invocations run on the device.
    assert args[-1].startswith(('exec ~/.local/bin/cx ','~/.local/bin/cx ')), args[-1][:80]
    args[-1]=args[-1].replace('~/.local/bin/cx',{remote_cx!r},1)
os.execv({ssh!r},[{ssh!r},*args])
''')
    (tools / 'ssh').chmod(0o700)
    view_env = {k: env_of(h, PATH=f"{tools}{os.pathsep}{base['PATH']}") for k, h in viewers.items()}
    sock = str(device / 'state/cx/managed.sock')
    evidence = dict(new=version(NEW), old=version(OLD) if OLD else None)
    daemon = None
    open_ptys = []

    def helper_raw(home, binary, op, op_args=None, distinct_machine=False):
        request = dict(version=1, id='pins', op=dict(op=op))
        if op_args is not None:
            request['op']['args'] = op_args
        payload = json.dumps(request).encode()
        # (The host key the helper reads must be root-owned: inside tests/isolate.sh a
        # nested namespace mounts the fixture sshd's key there, as compat_021.py.)
        mounts = f'mount --bind {shlex.quote(str(root / "host.pub"))} /etc/ssh/ssh_host_ed25519_key.pub'
        if distinct_machine:
            fake = root / 'machine-id'
            fake.write_text('0' * 32 + '\n')
            mounts += f' && mount --bind {shlex.quote(str(fake))} /etc/machine-id'
        command = ['unshare', '-rm', 'sh', '-c', mounts + ' && exec "$@"', 'sh', binary, 'helper']
        return subprocess.run(command, env=env_of(home), capture_output=True, timeout=30,
                              input=b'CX1 ' + str(len(payload)).encode() + b'\n' + payload)

    def helper_op(home, binary, op, op_args=None, distinct_machine=False):
        out = helper_raw(home, binary, op, op_args, distinct_machine)
        assert out.returncode == 0, out.stderr[-400:]
        response = json.loads(out.stdout.split(b'\n', 1)[1])
        assert not response['error'], response
        return response['result']

    def tmux(*a):
        out = subprocess.run(['tmux', '-S', sock, *a], env=dev_env, capture_output=True,
                             text=True, timeout=10)
        return out.stdout if out.returncode == 0 else None

    def install(binary):
        target = device / '.local/bin/cx'
        staged = target.with_name('cx.new')
        shutil.copyfile(binary, staged)
        staged.chmod(0o755)
        os.rename(staged, target)

    def device_pins():
        path = device / 'state/cx/device-pins.json'
        return json.loads(path.read_text()) if path.exists() else []

    def viewer_pins(v):
        path = viewers[v] / 'state/cx/session-pins.json'
        return json.loads(path.read_text()) if path.exists() else []

    def owned():
        found = set()
        marks = [f'HOME={h}\0'.encode() for h in (*viewers.values(), device)]
        for entry in pathlib.Path('/proc').iterdir():
            if entry.name.isdigit():
                try:
                    data = (entry / 'environ').read_bytes() + (entry / 'cmdline').read_bytes()
                except OSError:
                    continue
                if any(m in data for m in marks) or str(root).encode() in data:
                    found.add(int(entry.name))
        found.discard(os.getpid())
        return found

    class Viewer:
        """One viewer's UI on a PTY, opened on the device's screen."""

        def __init__(self, v):
            self.v = v
            self.p = pty_lib.Pty([NEW], view_env[v], viewers[v], 150, 44)
            open_ptys.append(self.p)
            self.settle(lambda: 'cx ›' in self.p.screen.display[0], 'the viewer never drew')
            self.p.write(b'z')
            self.settle(lambda: all(n in self.text() for n in NAMES), 'the device tiles never showed', 30)

        def text(self):
            return '\n'.join(self.p.screen.display)

        def settle(self, until, what, limit=20.0):
            end = time.monotonic() + limit
            while not until():
                assert time.monotonic() < end, f'viewer {self.v}: {what}:\n{self.text()}'
                assert self.p.proc.poll() is None, f'viewer {self.v} exited:\n{self.text()}'
                self.p.read(.05)
            self.p.read(.1)

        def focused(self):
            for line in self.p.screen.display:
                at = line.find('▌')
                if at < 0:
                    continue
                m = re.search(r'\b(orch|work)\b', line[at:].split('│')[0])
                if m:
                    return m.group(1)
            return None

        def focus(self, name):
            for key in (RIGHT, LEFT, RIGHT, b'\x1b[B', RIGHT, b'\x1b[A', RIGHT):
                if self.focused() == name:
                    break
                self.p.write(key)
                self.p.read(.25)
            self.settle(lambda: self.focused() == name, f'could not focus {name}')

        def marked(self, name):
            return re.search(re.escape(MARK) + r'\d*\s+' + name + r'\b', self.text()) is not None

        def capture(self, name):
            if CAPTURE:
                CAPTURE.mkdir(parents=True, exist_ok=True)
                (CAPTURE / f'{name}.txt').write_text(self.text())
                pty_lib.png(self.p.screen, CAPTURE / f'{name}.png')

        def close(self):
            self.p.write(b'\x03')
            end = time.monotonic() + 5
            while self.p.proc.poll() is None and time.monotonic() < end:
                self.p.read(.05)
            self.p.close()
            open_ptys.remove(self.p)

    try:
        install(NEW)
        keys = {name: helper_op(home, NEW, 'peer_identity')['client_key']
                for name, home in (('a', viewers['a']), ('b', viewers['b']), ('device', device))}
        remote = dict(id=f'{machine}:{account}', name='zeta', target=f'{account}@127.0.0.1',
                      account=account, host='zeta', status='unknown', observed_at=0)
        for v, home in viewers.items():
            # (Each viewer its own endpoint: the device never connects back to them.)
            peer = dict(id=f'viewer-{v}:{account}', name=f'viewer-{v}',
                        target=f'{account}@127.0.0.{2 if v == "a" else 3}',
                        account=account, host=f'viewer-{v}', status='unknown', observed_at=0)
            helper_op(device, NEW, 'peer_configure',
                      dict(peer=peer, host_key=host_key, client_key=keys[v]))
            helper_op(home, NEW, 'peer_configure',
                      dict(peer=remote, host_key=host_key, client_key=keys['device']),
                      distinct_machine=True)
            (home / 'state/cx/devices.json').write_text(json.dumps([remote]))
        conf = root / 'sshd.conf'
        conf.write_text(f'''Port {port}
ListenAddress 127.0.0.1
HostKey {root / 'host'}
PidFile {root}/sshd.pid
AuthorizedKeysFile {device}/.ssh/authorized_keys
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
AllowUsers {account}
''')
        daemon = subprocess.Popen([sshd, '-D', '-e', '-f', str(conf)],
                                  stdout=(root / 'sshd.log').open('wb'), stderr=subprocess.STDOUT)
        for _ in range(100):
            try:
                with socket.create_connection(('127.0.0.1', port), timeout=.1):
                    break
            except OSError:
                assert daemon.poll() is None, (root / 'sshd.log').read_text()[-400:]
                time.sleep(.05)
        for name in NAMES:
            out = subprocess.run([str(device / '.local/bin/cx'), 'new', '--directory', str(device),
                                  '--name', name, '--key', name], env=dev_env, capture_output=True,
                                 text=True, timeout=30)
            assert out.returncode == 0, out.stderr[-400:]

        # 1: A pins, B sees it; B unpins, A sees that.
        a = Viewer('a')
        a.focus('orch')
        a.p.write(b'P')
        a.settle(lambda: 'on every viewer' in a.text(), 'P did not pin on the device')
        a.settle(lambda: a.marked('orch'), 'no pin mark on A')
        a.settle(lambda: len(device_pins()) == 1, 'the device kept no pin')
        b = Viewer('b')
        b.settle(lambda: b.marked('orch'), "A's pin did not show on B")
        b.capture('shared-viewer-b-sees-a-pin-150x44')
        assert not b.marked('work'), b.text()
        assert all(p.get('shared') for p in viewer_pins('b')), viewer_pins('b')
        evidence['a_pinned_b_sees'] = dict(device_pins=len(device_pins()),
                                           b_records=len(viewer_pins('b')))
        b.focus('orch')
        b.p.write(b'P')
        b.settle(lambda: 'Unpinned' in b.text(), 'B did not unpin')
        b.settle(lambda: not device_pins(), 'the device kept the pin B unpinned')
        b.close()
        a.close()
        a = Viewer('a')
        a.settle(lambda: not a.marked('orch'), "B's unpin did not reach A")
        a.close()
        evidence['b_unpinned_a_sees'] = True

        if OLD:
            # 2: an older device: pins stay here, and say so.
            install(OLD)
            out = helper_raw(device, OLD, 'pin_set', dict(session={}, pinned=True))
            refused = out.returncode != 0 or b'"error":null' not in out.stdout
            assert refused and b'unknown variant' in out.stderr + out.stdout, (out.returncode, out.stderr[-300:])
            said = (out.stderr + out.stdout).decode(errors='replace')
            evidence['old_helper_refuses_pin_set'] = dict(
                exit=out.returncode, said=said[said.index('unknown variant'):][:40])
            a = Viewer('a')
            a.focus('work')
            a.p.write(b'P')
            a.settle(lambda: 'Pinned here only' in a.text(), 'no "here only" notice')
            a.settle(lambda: a.marked('work'), 'no pin mark on A')
            a.settle(lambda: 'pinned here only' in a.text(), 'the tile does not say "pinned here only"')
            a.capture('older-device-pinned-here-only-150x44')
            assert 'rror' not in a.text().split('\n', 1)[1], a.text()
            assert not device_pins(), device_pins()
            assert [p.get('shared', False) for p in viewer_pins('a')] == [False], viewer_pins('a')
            a.close()
            # Back to the new helper: A's pin moves to the device once; B sees it.
            install(NEW)
            a = Viewer('a')
            a.settle(lambda: len(device_pins()) == 1, "A's pin did not move to the device")
            a.settle(lambda: all(p.get('shared') for p in viewer_pins('a')), 'the moved pin is not shared')
            assert a.marked('work'), a.text()
            a.close()
            b = Viewer('b')
            b.settle(lambda: b.marked('work'), 'the moved pin did not show on B')
            b.close()
            assert len(device_pins()) == 1, device_pins()
            evidence['old_device_here_only_then_moved'] = True
        # 3: a shared pin follows its session's handoff, on the device.
        def listed():
            return helper_op(device, NEW, 'sessions')

        def by_name(name, handed_off):
            return next(s for s in listed() if s['name'] == name
                        and bool(s.get('successor')) == handed_off)

        def pinned_keys():
            return sorted(p['key'] for p in device_pins())

        before = pinned_keys()
        a = Viewer('a')
        a.focus('orch')
        a.p.write(b'P')
        a.settle(lambda: 'on every viewer' in a.text(), 'P did not pin orch on the device')
        a.settle(lambda: len(device_pins()) == len(before) + 1, 'the device kept no pin of orch')
        a.close()
        orch_key = next(k for k in pinned_keys() if k not in before)
        out = device / 'replace.out'
        line = (f'{shlex.quote(str(device / ".local/bin/cx"))} shell --detach --replace '
                f'> {shlex.quote(str(out))} 2>&1; echo DONE-$? >> {shlex.quote(str(out))}')
        target = f"={by_name('orch', False)['id']}:"
        tmux('send-keys', '-t', target, '-l', line)
        tmux('send-keys', '-t', target, 'Enter')
        end = time.monotonic() + 60
        while not (out.exists() and 'DONE-' in out.read_text()):
            assert time.monotonic() < end, ('the handoff never finished', tmux('capture-pane', '-p', '-t', target), out.read_text() if out.exists() else None)
            time.sleep(.1)
        said = out.read_text()
        assert '"moved":true' in said.replace(' ', '') and 'DONE-0' in said, said[-400:]
        old = by_name('orch', True)
        new = next(s for s in listed() if s.get('replaces') and not s.get('successor'))
        # (A listing moved it, and the listing says so: B pinned, A not.)
        assert new.get('pinned_at') and not old.get('pinned_at'), (old.get('pinned_at'), new.get('pinned_at'))
        moved_keys = pinned_keys()
        assert orch_key not in moved_keys and len(moved_keys) == len(before) + 1, moved_keys
        listed()
        assert pinned_keys() == moved_keys, 'a later listing moved it again'
        evidence['handoff_moved_pin'] = dict(device_pins=len(moved_keys),
                                             generation=new.get('generation'))
        for v in ('b', 'a'):
            w = Viewer(v)
            w.settle(lambda: re.search(re.escape(MARK) + r'\d*\s+orch\b[^│]*²', w.text()) is not None,
                     f'viewer {v}: the pin is not on the successor')
            w.settle(lambda: 'handed off' in w.text(), f'viewer {v}: no handed-off tile')
            w.capture(f'handoff-viewer-{v}-pin-on-successor-150x44')
            marks = [ln for ln in w.text().split('\n') if MARK in ln and 'orch' in ln]
            assert not any('handed off' in ln for ln in marks), w.text()
            w.close()
            assert pinned_keys() == moved_keys, f'viewer {v} changed the device pins: {pinned_keys()}'
        # A pin made on A once it handed off stays on A; B keeps its own.
        helper_op(device, NEW, 'pin_set', dict(session=old, pinned=True))
        listed()
        listed()
        old, new = by_name('orch', True), next(s for s in listed() if s.get('replaces') and not s.get('successor'))
        assert old.get('pinned_at') and new.get('pinned_at'), (old.get('pinned_at'), new.get('pinned_at'))
        assert orch_key in pinned_keys() and len(pinned_keys()) == len(before) + 2, pinned_keys()
        evidence['pin_after_handoff_stays'] = True
        evidence['result'] = 'PASS'
        print(json.dumps(evidence))
    finally:
        for p in list(open_ptys):
            p.close()
        tmux('kill-server')
        for home in viewers.values():
            subprocess.run(['tmux', '-S', str(home / 'state/cx/managed.sock'), 'kill-server'],
                           capture_output=True)
            ssh_dir = home / 'state/cx/ssh'
            for master in ssh_dir.glob('*') if ssh_dir.exists() else []:
                if master.is_socket():
                    subprocess.run([ssh, '-F', '/dev/null', '-S', str(master), '-O', 'exit', 'cx'],
                                   capture_output=True, timeout=5)
        if daemon:
            daemon.terminate()
            daemon.wait(timeout=5)
        end = time.monotonic() + 3
        while owned() and time.monotonic() < end:
            time.sleep(.1)
        left = owned()
        for pid in left:
            try:
                os.kill(pid, 9)
            except OSError:
                pass
        tmp.cleanup()
        if left:
            print(json.dumps(dict(cleanup_killed=len(left))), file=sys.stderr)


if __name__ == '__main__':
    main()
