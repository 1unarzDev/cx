#!/usr/bin/env python3
"""The device answers an agent's folder-trust question by itself (`trust-answer-v1`), for
sessions started without --detach (`cx new`, as the viewer's New card and keys do), in
tests/isolate.sh with a private HOME, state and tmux dir. Nothing is typed by the test.

Fake agents (bash copied as `claude` / `codex`, their ~/.bashrc drawing the screens) log
every byte they read to keys.log in their folder; the folder name picks the screen:
  trust    Claude Code 2.1's trust menu, cursor on "No, exit" (Enter there exits)
  ctrust   Codex 0.174's "Trust this folder?" menu, cursor moved off "Trust and continue"
  perm     a permission question (never answered: no byte may arrive)
  bypass   the bypass-mode warning (never answered)
  talk     the input box already shown, with the trust question's words in the transcript

  python tests/trust_answer_live.py [path/to/cx] [--ssh]

--ssh: the same on device `fixture`, a loopback sshd whose helper is this cx with the same
HOME and state; the watcher runs on the device side. With CX_TEST_NO_TRUST_ANSWER=1 (debug
builds) the device does not answer, and the answer checks fail.
"""
import contextlib, json, os, pathlib, shutil, socket, subprocess, sys, tempfile, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import isolation  # noqa: E402

isolation.isolate()
ROOT = pathlib.Path(__file__).resolve().parent.parent
ARGS = sys.argv[1:]
SSH = '--ssh' in ARGS
POS = [a for a in ARGS if not a.startswith('--')]
CX = pathlib.Path(POS[0] if POS else ROOT / 'target/debug/cx').resolve()
tmp = pathlib.Path(tempfile.mkdtemp(prefix='cx-ta-', dir='/tmp'))  # short: sun_path
home, fake = tmp / 'home', tmp / 'bin'
for d in (home, fake, tmp / 'tmux', tmp / 'agent'):
    d.mkdir(parents=True, exist_ok=True)
for agent in ('claude', 'codex'):
    shutil.copy2(shutil.which('bash'), tmp / 'agent' / agent)
    (fake / agent).write_text(f'''#!/bin/sh
[ "$1" = --version ] && {{ echo "9.9.9 (fake)"; exit 0; }}
exec {tmp}/agent/{agent} -i
''')
    (fake / agent).chmod(0o755)
(home / '.bashrc').write_text(r'''
case "$0" in *claude|*codex) ;; *) return ;; esac
LOG=$PWD/keys.log; : > "$LOG"
key() { IFS= read -rsn1 k || exit 0; }
log() { printf '%s\n' "$1" >> "$LOG"; }
# menu CURSOR START YES HEADER... -- OPTION...: arrows move, Enter picks; exits unless on YES.
menu() {
  cur=$1 sel=$2 yes=$3; shift 3; head=(); while [ "$1" != -- ]; do head+=("$1"); shift; done; shift
  opts=("$@")
  draw() { printf '\033[2J\033[H'; printf ' %s\n' "${head[@]}"
    for i in "${!opts[@]}"; do [ $i = $sel ] && printf '%s %s\n' "$cur" "${opts[$i]}" || printf '  %s\n' "${opts[$i]}"; done
    printf ' Enter to confirm · Esc to cancel\n'; }
  draw
  while key; do
    case "$k" in
      $'\e') IFS= read -rsn2 r
             case "$r" in '[B') log down; [ $sel -lt $((${#opts[@]}-1)) ] && sel=$((sel+1));;
                           '[A') log up; [ $sel -gt 0 ] && sel=$((sel-1));; *) log "esc$r";; esac; draw;;
      '') log enter; break;;
      *) log "$(printf %q "$k")";;
    esac
  done
  [ $sel = $yes ] || { printf '\033[2J\033[H'; echo "exited at ${head[0]}"; exec sleep 600; }
  printf '\033[2J\033[H'
}
any() { while key; do log "$(printf %q "$k")"; done; exit 0; }
prompt() { printf '%s\n' "$@"; printf '❯\xc2\xa0\n  ? for shortcuts\n'; any; }
case "${PWD##*/}" in
  trust) menu '❯' 0 1 'Quick safety check: Is this a project you created or one you trust? (Like your' \
           'Saying yes trusts that whole repository, including anything added there later,' -- \
           'No, exit' 'Yes, I trust this folder and its repository'
         prompt TRUSTED;;
  ctrust) menu '›' 1 0 'Folder access' "$PWD" \
           'Trust this folder? Codex can read, edit, and run files here, subject to your permission settings.' -- \
           '1. Trust and continue' '2. Back to Agent Command Center'
         prompt TRUSTED;;
  perm) printf ' Bash command\n   rm -rf build\n Do you want to proceed?\n ❯ 1. Yes\n   2. No, and tell Claude what to do differently (esc)\n'
        any;;
  bypass) printf ' WARNING: Claude Code running in Bypass Permissions mode\n ❯ 1. No, exit\n   2. Yes, I accept\n'
        any;;
  talk) prompt ' Do you trust the files in this folder?' ' ❯ No, exit' '   Yes, I trust this folder and its repository';;
esac
''')
env = dict(os.environ, HOME=str(home), XDG_STATE_HOME=str(home / '.local/state'),
           XDG_CONFIG_HOME=str(home / '.config'), XDG_CACHE_HOME=str(home / '.cache'),
           TMUX_TMPDIR=str(tmp / 'tmux'), SHELL='/bin/sh', TERM='xterm-256color',
           PATH=f"{fake}:{os.environ.get('PATH', '/usr/bin:/bin')}")
env.pop('TMUX', None)
env.pop('TMUX_PANE', None)
SOCKET = home / '.local/state/cx/managed.sock'
D = ['--device', 'fixture'] if SSH else []
failures = []


def check(name, ok, detail=''):
    print(('ok   ' if ok else 'FAIL ') + name + (f'  ({detail})' if detail and not ok else ''))
    if not ok:
        failures.append(name)


def cx(*args, timeout=120):
    return subprocess.run([str(CX), *args], env=env, cwd=home, capture_output=True, text=True,
                          timeout=timeout)


def tm(*args):
    assert str(SOCKET).startswith(str(tmp)), 'only the fixture server'
    return subprocess.run(['tmux', '-S', str(SOCKET), *args], env=env, capture_output=True,
                          text=True, timeout=10).stdout


def until(cond, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if cond():
            return True
        time.sleep(0.1)
    return cond()


def start(provider, folder, *extra):
    """`cx new` (no --detach, nothing driven): the session and when it was created."""
    (home / folder).mkdir(exist_ok=True)
    r = cx('new', '--provider', provider, '--directory', str(home / folder), *extra, *D)
    assert r.returncode == 0, r.stderr
    return json.loads(r.stdout), time.monotonic()


def screen(s):
    return tm('capture-pane', '-p', '-t', f"={s['id']}:")


def keys(folder):
    log = home / folder / 'keys.log'
    return log.read_text() if log.exists() else ''


def watchers():
    """trust-answer processes in this pid namespace (tests/isolate.sh: only the fixture's)."""
    out = subprocess.run(['pgrep', '-fa', 'trust-answer'], capture_output=True, text=True).stdout
    return [l for l in out.splitlines() if ' trust-answer ' in l]


def run():
    # Started first, checked last: the watcher stays its full 30 s and must send nothing.
    perm, _ = start('claude', 'perm')
    bypass, _ = start('claude', 'bypass', '--yolo')
    talk, _ = start('claude', 'talk')
    check('a watcher runs for each new agent session', until(lambda: len(watchers()) >= 2, 3), str(watchers()))

    for provider, folder in (('claude', 'trust'), ('codex', 'ctrust')):
        before = len(watchers())
        s, t0 = start(provider, folder)
        ok = until(lambda: 'TRUSTED' in screen(s), 3.0)
        took = time.monotonic() - t0
        check(f'{provider}: the trust question is answered within 3 s, nothing typed by anyone',
              ok and 'exited at' not in screen(s), screen(s))
        print(f'     ({provider} trust answered after {took:.1f} s)')
        log = keys(folder)
        check(f'{provider}: the cursor was moved to the trust option, then Enter',
              log.split() in (['down', 'enter'], ['up', 'enter'], ['down', 'up', 'enter']), log)
        check(f'{provider}: its watcher ends after answering once',
              until(lambda: len(watchers()) <= before, 5), str(watchers()))
        time.sleep(1)
        check(f'{provider}: nothing more once the input box shows', keys(folder) == log, keys(folder))

    check('talk: the input box is never typed into', until(lambda: '? for shortcuts' in screen(talk), 5)
          and keys('talk') == '', keys('talk'))
    check('the watchers end within their bound', until(lambda: not watchers(), 45), str(watchers()))
    check('a permission question gets no keys', keys('perm') == '' and 'Do you want to proceed' in screen(perm),
          keys('perm') + screen(perm))
    check('a bypass warning gets no keys', keys('bypass') == '' and 'Bypass' in screen(bypass),
          keys('bypass') + screen(bypass))
    check('talk: still no keys', keys('talk') == '', keys('talk'))


@contextlib.contextmanager
def loopback():
    """Device `fixture`: a private sshd on 127.0.0.1 whose helper runs with this HOME and state."""
    account = os.environ.get('USER') or subprocess.check_output(['id', '-un'], text=True).strip()
    sshd = shutil.which('sshd') or '/usr/sbin/sshd'
    real_ssh = shutil.which('ssh')
    with socket.socket() as so:
        so.bind(('127.0.0.1', 0))
        port = so.getsockname()[1]
    for name in ('host', 'key'):
        subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(tmp / name)], check=True,
                       timeout=10)
    (tmp / 'authorized').write_text((tmp / 'key.pub').read_text())
    (tmp / 'sshd.conf').write_text(f"""Port {port}
ListenAddress 127.0.0.1
HostKey {tmp}/host
PidFile {tmp}/sshd.pid
AuthorizedKeysFile {tmp}/authorized
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
AllowUsers {account}
""")
    host_key = (tmp / 'host.pub').read_text().split()
    (tmp / 'known').write_text(f'[127.0.0.1]:{port} {host_key[0]} {host_key[1]}\n')
    (tmp / 'client.conf').write_text(f"""Host fixture
 HostName 127.0.0.1
 Port {port}
 User {account}
 IdentityFile {tmp}/key
 IdentitiesOnly yes
 IdentityAgent none
 UserKnownHostsFile {tmp}/known
 GlobalKnownHostsFile /dev/null
 StrictHostKeyChecking yes
""")
    keys_ = ['HOME', 'XDG_STATE_HOME', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'TMUX_TMPDIR', 'SHELL', 'PATH']
    if 'CX_TEST_NO_TRUST_ANSWER' in env:
        keys_.append('CX_TEST_NO_TRUST_ANSWER')
    device_env = ' '.join(f'{k}={env[k]}' for k in keys_)
    tools = tmp / 'tools'
    tools.mkdir()
    (tools / 'ssh').write_text(f"""#!{sys.executable}
import os,sys
args=sys.argv[1:]
if '-F' in args:
 pos=args.index('-F');del args[pos:pos+2]
# The device's cx is the fixture's (HOME, state and tmux dir private); never the account's
# own ~/.local/bin/cx: any other remote command runs `true`.
HOSTS=('fixture',)
if '-G' not in args and '-O' not in args and '-N' not in args:
 at=max((i for i,a in enumerate(args) if a in HOSTS),default=len(args))
 cmd=' '.join(args[at+1:]);new=None
 if not cmd:pass
 elif cmd=='exec ~/.local/bin/cx helper':new={f'exec env {device_env} {CX} helper'!r}
 elif cmd=='exit 0':pass
 else:new='true'
 if new is not None:args[at+1:]=[new]
os.execv({real_ssh!r},[{real_ssh!r},'-F',{str(tmp / 'client.conf')!r},*args])
""")
    (tools / 'ssh').chmod(0o700)
    store = home / '.local/state/cx'
    store.mkdir(parents=True, exist_ok=True)
    (store / 'devices.json').write_text(json.dumps([dict(
        id='fixture:fixture', name='fixture', target='fixture', account=account, host='fixture',
        status='unknown', observed_at=0)]))
    (store / 'devices.json').chmod(0o600)
    daemon = subprocess.Popen([sshd, '-D', '-e', '-f', str(tmp / 'sshd.conf')],
                              stdout=(tmp / 'sshd.log').open('wb'), stderr=subprocess.STDOUT,
                              start_new_session=True)
    path = env['PATH']
    env['PATH'] = f'{tools}{os.pathsep}{path}'
    try:
        for _ in range(100):
            assert daemon.poll() is None, (tmp / 'sshd.log').read_text()[-400:]
            try:
                with socket.create_connection(('127.0.0.1', port), timeout=0.1):
                    break
            except OSError:
                time.sleep(0.05)
        yield
    finally:
        for master in (store / 'ssh').glob('*') if (store / 'ssh').exists() else ():
            if master.is_socket():
                subprocess.run([real_ssh, '-F', '/dev/null', '-S', str(master), '-O', 'exit', 'cx'],
                               capture_output=True, timeout=5)
        env['PATH'] = path
        daemon.terminate()
        daemon.wait(timeout=5)


try:
    if SSH:
        with loopback():
            run()
    else:
        run()
finally:
    if SOCKET.exists():
        tm('kill-server')
    shutil.rmtree(tmp, ignore_errors=True)

print(f'{len(failures)} failed' if failures else 'all passed')
sys.exit(1 if failures else 0)
