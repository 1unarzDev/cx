#!/usr/bin/env python3
"""Slow owned shell: CX hands off at once and the terminal paints as it starts."""
import fcntl, json, os, pathlib, pty, select, struct, subprocess, sys, tempfile, termios, time
import pyte


def on_device(text):
    """A device's screen (where cx opens, v0.6.0): its SESSIONS rule, not the picker."""
    return 'SESSIONS' in text and 'cx › network' not in text
binary = str(pathlib.Path(sys.argv[1]).resolve())
def process_identity(pid):
    try:
        # The command name may contain spaces and closing parentheses.
        fields = pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    except (FileNotFoundError, ProcessLookupError):
        return None
    return fields[19], fields[0]

def stop_owned_tmux(socket, env):
    # kill-server acknowledges the request before shells finish their exit hooks.
    # Pin identities before stopping, then wait without signalling recycled PIDs.
    owned = set()
    for command in [
        ['display-message', '-p', '#{pid}'],
        ['list-panes', '-a', '-F', '#{pane_pid}'],
    ]:
        result = subprocess.run(['tmux', '-S', socket, *command], env=env,
                                capture_output=True, text=True, timeout=5)
        if result.returncode == 0:
            owned.update(int(pid) for pid in result.stdout.split())
    identities = {pid: process_identity(pid) for pid in owned}
    subprocess.run(['tmux', '-S', socket, 'kill-server'], env=env,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
    deadline = time.monotonic() + 5
    while True:
        alive = []
        for pid, original in identities.items():
            current = process_identity(pid)
            if original is not None and current is not None and current[0] == original[0] and current[1] != 'Z':
                alive.append(pid)
        if not alive:
            return
        assert time.monotonic() < deadline, f'Owned fixture tmux processes did not exit: {alive}'
        time.sleep(.02)

with tempfile.TemporaryDirectory(prefix='cx-startup-loader-', ignore_cleanup_errors=True) as tmp:
    root = pathlib.Path(tmp)
    state = root/'state/cx'; state.mkdir(parents=True)
    launch = root/'bash'
    launch.write_text('#!/bin/sh\nsleep 2\nprintf "CX_READY_SCREEN\\n"\nexec /bin/bash --noprofile --norc "$@"\n')
    launch.chmod(0o700)
    (state/'launcher.json').write_text(json.dumps(str(launch)))
    env = dict(os.environ, HOME=tmp, XDG_STATE_HOME=str(root/'state'), SHELL=str(launch), TERM='xterm-256color', HTTPS_PROXY='http://127.0.0.1:9')
    for key in ['TMUX', 'TMUX_PANE']: env.pop(key, None)
    # Avoid systemd inheriting the real user's environment into this fixture.
    socket = str(state/'managed.sock')
    subprocess.run(['tmux','-S',socket,'-f','/dev/null','new-session','-d','-s','bootstrap','sleep 60'],env=env,check=True)
    master, slave = pty.openpty(); before = termios.tcgetattr(slave)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH',24,100,0,0))
    def tty(): os.setsid(); fcntl.ioctl(slave,termios.TIOCSCTTY,0)
    proc = subprocess.Popen([binary],env=env,cwd=tmp,stdin=slave,stdout=slave,stderr=slave,preexec_fn=tty)
    class Screen(pyte.Screen):
        def report_device_status(self,*args,**kwargs): pass
    screen=Screen(100,24); stream=pyte.Stream(screen)
    raw=bytearray()
    def read(seconds=.1):
        end=time.monotonic()+seconds
        while time.monotonic()<end:
            if select.select([master],[],[],.02)[0]:
                chunk=os.read(master,65536); raw.extend(chunk); stream.feed(chunk.decode(errors='replace'))
    def text(): return '\n'.join(screen.display)
    def wait(predicate):
        end=time.monotonic()+12
        while not predicate() and time.monotonic()<end: read()
        assert predicate(), text()
    try:
        # This device's screen (or, with only this device, its welcome; Esc is plain
        # SSH), then its Files (`f`), where `!` Enter opens the New card (`s`: a shell).
        wait(lambda:on_device(text()) or 'plain ssh' in text()); read(.4)
        os.write(master,b'\x1b'); read(.5)
        os.write(master,b'f'); wait(lambda:' NOR ' in text()); read(.4)
        os.write(master,b'!\r'); wait(lambda:'New ·' in text() and 'Shell' in text())
        os.write(master,b's'); pressed=time.monotonic()
        # The native client attaches while the shell still starts (it sleeps 2 s): the
        # viewer's own control-mode client (its live watch) is not a native attach.
        def native_clients():
            clients=subprocess.check_output(['tmux','-S',socket,'list-clients','-F','#{client_control_mode} #{client_pid}'],env=env,text=True)
            return [c for c in clients.splitlines() if not c.startswith('1 ')]
        while not native_clients():
            assert time.monotonic()-pressed<1.5, 'no native attach while the terminal starts:\n'+text()
            read(.05)
        assert 'CX_READY_SCREEN' not in text()
        wait(lambda:'CX_READY_SCREEN' in text())
        os.write(master,b'printf done > loader-proof\r')
        wait(lambda:(root/'loader-proof').exists())
        # The attach handoff stays on the alternate screen, where tmux paints over
        # cx's last frame: the primary screen, with a prior attach's "[detached]"
        # teardown text, is never shown before tmux repaints.
        assert b'\x1b[?1049l' not in raw, 'handoff showed the primary screen'
        os.write(master,b'\x1c'); wait(lambda:on_device(text()))
        os.write(master,b'\x03');proc.wait(timeout=5)
        assert termios.tcgetattr(slave)==before
    finally:
        if proc.poll() is None: proc.kill();proc.wait()
        try:
            stop_owned_tmux(socket, env)
        finally:
            os.close(master);os.close(slave)
print(json.dumps({'result':'PASS','checks':['native attach while the shell starts, which then paints in it','handoff stays on the alternate screen (no stale detach-text flash)','single handoff accepts input and restores viewer/termios','owned tmux server and panes exit before temporary state removal']}))
