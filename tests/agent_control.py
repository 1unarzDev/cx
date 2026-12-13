#!/usr/bin/env python3
"""`cx send|read|wait|clear|compact|handoff` and `--detach` launches, in tests/isolate.sh
with a private HOME, state and tmux dir. A fake Claude (bash copied as `claude`, its
~/.bashrc a line loop) writes Claude's native session record, so cx sees its idle/busy
status and conversation id the way it sees a real one.

Every refusal is checked twice: the error, and that no byte reached any pane (each pane's
output is logged with pipe-pane; a refused marker must appear in none of them).

  python tests/agent_control.py [path/to/cx] [--ssh [--helper OLD_CX]]

--ssh: the same driving on device `fixture`, a loopback sshd whose helper (this cx, or
--helper OLD_CX) runs with the same HOME and state. A helper without session previews
must be refused before anything starts; an older one with them must drive the same,
its clears reported unconfirmed (no conversation ids).
"""
import contextlib, json, os, pathlib, shutil, socket, subprocess, sys, tempfile, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import isolation  # noqa: E402

isolation.isolate()
ROOT = pathlib.Path(__file__).resolve().parent.parent
ARGS = [a for a in sys.argv[1:]]
SSH = '--ssh' in ARGS
HELPER = ARGS[ARGS.index('--helper') + 1] if '--helper' in ARGS else None
POS = [a for i, a in enumerate(ARGS) if not a.startswith('--') and (i == 0 or ARGS[i - 1] != '--helper')]
CX = pathlib.Path(POS[0] if POS else ROOT / 'target/debug/cx').resolve()
HELPER = str(pathlib.Path(HELPER).resolve()) if HELPER else str(CX)
tmp = pathlib.Path(tempfile.mkdtemp(prefix='cx-ag-', dir='/tmp'))  # short: sun_path
home, fake, proj, logs = tmp / 'home', tmp / 'bin', tmp / 'home/proj', tmp / 'logs'
for d in (home, fake, proj, logs, tmp / 'tmux'):
    d.mkdir(parents=True, exist_ok=True)
shutil.copy2(shutil.which('bash'), fake / 'claude')
# The fake agent: native record (pid, procStart, sessionId, status), a "> " prompt, and
# replies to the lines cx types. FAKE_TRUST shows a startup question first.
(home / '.bashrc').write_text(r'''
case "$0" in *claude) ;; *) return ;; esac
REC=$HOME/.claude/sessions/$$.json; mkdir -p "$HOME/.claude/sessions"
START=$(cut -d' ' -f22 /proc/$$/stat)
SID=$(cat /proc/sys/kernel/random/uuid)
rec() { printf '{"pid":%d,"procStart":"%s","sessionId":"%s","cwd":"%s","status":"%s"}' \
  $$ "$START" "$SID" "$PWD" "$1" > "$REC.tmp" && mv "$REC.tmp" "$REC"; }
if [ -e "$HOME/trust-question" ]; then
  echo "Do you trust the files in this folder?"; echo " 1. Yes, I trust this folder"
  IFS= read -r answer; echo "trusted"
fi
rec idle; printf '> '
while IFS= read -r line; do
  rec busy
  case "$line" in
    /clear) SID=$(cat /proc/sys/kernel/random/uuid); echo "(no content)";;
    /new) echo "codex-like";;
    /compact*) sleep 2; echo "Compacted: ${line#/compact}";;
    "Write a handoff document to "*) p=${line#Write a handoff document to }; p=${p%% for a fresh*}
       sleep 1; printf '# handoff\nnext: finish\n' > "$p"; echo DONE;;
    "Read "*) echo "READING ${line#Read }";;
    *) echo "GOT: $line";;
  esac
  sleep 0.5; rec idle; printf '> '
done
exit
''')
env = dict(os.environ, HOME=str(home), XDG_STATE_HOME=str(home / '.local/state'),
           XDG_CONFIG_HOME=str(home / '.config'), XDG_CACHE_HOME=str(home / '.cache'),
           TMUX_TMPDIR=str(tmp / 'tmux'), SHELL='/bin/sh', TERM='xterm-256color',
           PATH=f"{fake}:{os.environ.get('PATH', '/usr/bin:/bin')}")
env.pop('TMUX', None)
env.pop('TMUX_PANE', None)
SOCKET = home / '.local/state/cx/managed.sock'
REGISTRY = home / '.local/state/cx/agent-sessions.json'
failures = []


def check(name, ok, detail=''):
    print(('ok   ' if ok else 'FAIL ') + name + (f'  ({detail})' if detail and not ok else ''))
    if not ok:
        failures.append(name)


def cx(*args, extra=None, timeout=120):
    return subprocess.run([str(CX), *args], env=dict(env, **(extra or {})), cwd=proj,
                          capture_output=True, text=True, timeout=timeout)


def tm(*args):
    assert str(SOCKET).startswith(str(tmp)), 'only the fixture server'
    return subprocess.run(['tmux', '-S', str(SOCKET), *args], env=env, capture_output=True,
                          text=True, timeout=10).stdout


def detach(*args):
    r = cx(*args)
    assert r.returncode == 0, (args, r.stderr)
    return json.loads(r.stdout.splitlines()[0])


def session(sid):
    return next((s for s in json.loads(cx('sessions').stdout) if s['id'] == sid), None)


def screen(sid):
    return cx('read', sid).stdout


def until(cond, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if cond():
            return True
        time.sleep(0.25)
    return False


piped = set()


def pipe_all():
    """Log every pane's output (new panes too) for the stray-input check."""
    for pane in tm('list-panes', '-a', '-F', '#{pane_id}').split():
        if pane not in piped:
            tm('pipe-pane', '-t', pane, f"cat >> {logs}/{pane.lstrip('%')}.log")
            piped.add(pane)


def nowhere(marker):
    time.sleep(0.5)
    return not any(marker in p.read_text(errors='replace') for p in logs.glob('*.log'))


def refused(name, args, says, marker, extra=None):
    r = cx(*args, extra=extra)
    check(f'{name}: refused', r.returncode != 0 and says in r.stderr, r.stderr.strip() or r.stdout)
    check(f'{name}: nothing reached any pane', nowhere(marker))


def local():
    # --- start and drive a shell ---
    w = detach('shell', '--detach')
    wid = w['id']
    check('detach prints the id as JSON', wid.startswith('cx-') and w['provider'] == 'shell')
    owned = json.loads(REGISTRY.read_text())
    check('detach records it as owned', any(o['id'] == wid for o in owned))
    check('session is listed', until(lambda: session(wid) is not None))
    r = cx('send', wid, 'echo cx-$((6*7))')
    check('send', r.returncode == 0, r.stderr)
    r = cx('wait', wid, '--quiet', '1', '--timeout', '20')
    check('wait settles', r.returncode == 0 and json.loads(r.stdout)['state'] in ('idle', 'quiet'),
          r.stdout + r.stderr)
    check('read shows the output', until(lambda: 'cx-42' in screen(wid)), screen(wid))
    r = cx('read', wid, '-n', '1')
    check('read -n keeps the last lines', len(r.stdout.splitlines()) == 1, r.stdout)
    note = tmp / 'note.txt'
    note.write_text('echo one-$((1+1))\necho two-$((1+2))\n')
    r = cx('send', wid, '--file', str(note))
    check('multi-line send', r.returncode == 0 and until(
        lambda: 'one-2' in screen(wid) and 'two-3' in screen(wid)), r.stderr + screen(wid))
    r = cx('wait', wid, '--for', 'two-3', '--timeout', '10')
    check('wait --for', r.returncode == 0 and 'two-3' in r.stdout, r.stdout + r.stderr)
    r = cx('wait', wid, '--for', 'never-shown', '--timeout', '1')
    check('wait --for times out with 2', r.returncode == 2, str(r.returncode))

    # Decoys: the user's own sessions, never started with --detach; one takes the
    # worker's name.
    decoy = json.loads(cx('new', '--directory', str(proj), '--name', w['name']).stdout)
    decoy2 = json.loads(cx('new', '--provider', 'claude', '--directory', str(proj),
                           '--name', 'user-orchestrator').stdout)
    v = detach('shell', '--detach')  # for the pane and process changes
    until(lambda: all(session(i) for i in (decoy['id'], decoy2['id'], v['id'])))
    pipe_all()

    r = cx('send', wid, 'echo DRY-1', '--dry-run')
    check('dry-run names the target and bytes', r.returncode == 0 and wid in r.stdout
          and 'echo DRY-1' in r.stdout, r.stdout + r.stderr)
    check('dry-run sends nothing', nowhere('DRY-1'))
    refused('an unowned session (same name)', ['send', decoy['id'], 'echo MARK-1'],
            'not started with --detach', 'MARK-1')
    refused('an unowned agent', ['send', decoy2['id'], 'MARK-2'], 'not started with --detach', 'MARK-2')
    refused('a name instead of the id', ['send', w['name'], 'echo MARK-3'],
            'not started with --detach', 'MARK-3')
    refused('another terminal than the starter', ['send', wid, 'echo MARK-4'], 'only that terminal',
            'MARK-4', extra={'TMUX': f'{SOCKET},1,9', 'TMUX_PANE': '%99'})
    refused('clear on a shell', ['clear', wid, '--discard'], 'not an agent', 'MARK-none')
    r = cx('clear', wid)
    check('clear needs --handoff or --discard', r.returncode != 0 and '--handoff' in r.stderr, r.stderr)
    r = cx('send', wid, 'echo \x1b[201~MARK-5')
    check('control characters in text are refused', r.returncode != 0 and nowhere('MARK-5'), r.stderr)

    # Its own pane: the registry says this caller started it, from inside it.
    me = session(wid)
    pane = tm('display-message', '-p', '-t', me['terminal']['session_id'], '#{pane_id}').strip()
    number = me['terminal']['session_id'].lstrip('$')
    inside = {'TMUX': f"{SOCKET},{me['terminal']['server_pid']},{number}", 'TMUX_PANE': pane}
    reg = json.loads(REGISTRY.read_text())
    for o in reg:
        if o['id'] == wid:
            o['owner'] = f'{SOCKET}:{pane}'
    REGISTRY.write_text(json.dumps(reg))
    refused('its own terminal', ['send', wid, 'echo MARK-6'], 'this terminal itself', 'MARK-6',
            extra=inside)
    for o in reg:
        if o['id'] == wid:
            o['owner'] = None
    REGISTRY.write_text(json.dumps(reg))

    # The worker's pane split: input would land in the new one.
    vs = session(v['id'])
    tm('split-window', '-d', '-t', vs['terminal']['session_id'])
    tm('select-pane', '-t', f"{vs['terminal']['session_id']}:.1")
    pipe_all()
    refused('a split pane', ['send', v['id'], 'echo MARK-7'], 'its process changed', 'MARK-7')
    tm('kill-pane', '-t', f"{vs['terminal']['session_id']}:.1")
    # Its process replaced in place.
    tm('respawn-pane', '-k', '-t', vs['terminal']['session_id'], 'sh')
    until(lambda: session(v['id']) and session(v['id'])['pid'] != vs['pid'])
    pipe_all()
    refused('a respawned process', ['send', v['id'], 'echo MARK-8'], 'changed since it started', 'MARK-8')
    # The registry's terminal generation no longer matches (a restarted server).
    reg = json.loads(REGISTRY.read_text())
    for o in reg:
        if o['id'] == wid:
            o['terminal']['server_pid'] += 1
    REGISTRY.write_text(json.dumps(reg))
    refused('another server generation', ['send', wid, 'echo MARK-9'], 'its terminal changed', 'MARK-9')
    for o in reg:
        if o['id'] == wid:
            o['terminal']['server_pid'] -= 1
    REGISTRY.write_text(json.dumps(reg))

    # An orchestrator in a cx pane: what it starts from there, only it drives.
    orch = detach('shell', '--detach')['id']
    inner_json = tmp / 'inner.json'
    cx('send', orch, f'{CX} shell --detach > {inner_json}')
    check('a session starts one from inside its pane', until(
        lambda: inner_json.exists() and inner_json.read_text().strip().endswith('}')), screen(orch))
    inner = json.loads(inner_json.read_text())['id']
    reg = {o['id']: o for o in json.loads(REGISTRY.read_text())}
    check('owned by that pane', (reg[inner]['owner'] or '').startswith(f'{SOCKET}:%'), str(reg.get(inner)))
    pipe_all()
    cx('send', orch, f'{CX} send {inner} "echo INNER-$((2+3))"')
    check('it drives what it started', until(lambda: 'INNER-5' in screen(inner)), screen(inner))
    refused('another caller than that pane', ['send', inner, 'echo PANE-ELEVEN'], 'only that terminal',
            'PANE-ELEVEN')
    cx('send', orch, f'{CX} send {orch} "echo SELF-$((6+6))" 2> {tmp}/self.err')
    check('from inside, its own session is refused', until(lambda: (tmp / 'self.err').exists()
          and 'only that terminal' in (tmp / 'self.err').read_text())
          and 'SELF-12' not in screen(orch).split(), screen(orch))
    cx('kill', inner, '--yes')
    cx('kill', orch, '--yes')

    # --- a fake Claude: first prompt, clear, compact, handoff ---
    (home / 'trust-question').write_text('')
    r = cx('claude', '--detach', '--prompt', 'hello MARK-10', timeout=120)
    t = json.loads(r.stdout.splitlines()[0]) if r.stdout else {}
    check('a startup question stops the first prompt', r.returncode != 0
          and 'startup question' in r.stderr, r.stderr)
    pipe_all()
    check('nothing typed into the question', nowhere('MARK-10'))
    (home / 'trust-question').unlink()
    if t:
        r = cx('send', t['id'], '--key', 'enter')
        check('answer it with a key', r.returncode == 0 and until(lambda: 'trusted' in screen(t['id'])),
              r.stderr)
        cx('kill', t['id'], '--yes')

    handoff = tmp / 'handoff.md'
    handoff.write_text('# task\ndo the thing\n')
    c = detach('claude', '--detach', '--handoff', str(handoff))
    cid = c['id']
    check('detach --handoff types the read prompt',
          until(lambda: f'READING {handoff} and continue from it.' in screen(cid), 30), screen(cid))
    check('the agent is seen with native status',
          until(lambda: (session(cid) or {}).get('activity') == 'idle'), str(session(cid)))
    native = lambda: (session(cid) or {}).get('conversation')
    check('its conversation id is seen', until(lambda: native() is not None), str(session(cid)))
    pipe_all()

    # Busy: context changes are refused.
    cx('send', cid, 'busy-for-a-moment')
    r = cx('clear', cid, '--discard')
    check('clear while it works is refused', r.returncode != 0 and 'needs it idle' in r.stderr, r.stderr)
    cx('wait', cid, '--timeout', '20')
    empty = tmp / 'empty.md'
    empty.write_text('')
    refused('an empty handoff', ['clear', cid, '--handoff', str(empty)], 'missing or empty', 'MARK-none')
    refused('a missing handoff', ['clear', cid, '--handoff', str(tmp / 'nope.md')], 'missing or empty',
            'MARK-none')

    before = native()
    out = tmp / 'h2.md'
    r = cx('handoff', cid, '--out', str(out), timeout=120)
    check('handoff waits for the file and prints its path', r.returncode == 0
          and r.stdout.strip() == str(out) and out.read_text().startswith('# handoff'), r.stdout + r.stderr)
    r = cx('handoff', cid, '--out', str(out))
    check('handoff never overwrites', r.returncode != 0 and 'exists already' in r.stderr, r.stderr)
    r = cx('clear', cid, '--handoff', str(out), timeout=120)
    res = json.loads(r.stdout) if r.returncode == 0 else {}
    check('clear --handoff', r.returncode == 0 and res.get('confirmed') is True, r.stdout + r.stderr)
    check('the clear started a new conversation', native() not in (None, before))
    check('then it reads the handoff', until(lambda: f'READING {out} and continue' in screen(cid), 15),
          screen(cid))
    cx('wait', cid, '--timeout', '20')
    r = cx('compact', cid, 'keep', 'the', 'api', timeout=120)
    check('compact waits until done', r.returncode == 0 and 'Compacted:  keep the api' in screen(cid)
          and json.loads(r.stdout)['state'] == 'idle', r.stdout + r.stderr + screen(cid))

    # Stop: kill forgets it; afterwards writes say it ended / is not owned.
    r = cx('kill', cid, '--yes')
    check('kill the captured id', r.returncode == 0, r.stderr)
    check('kill forgets it', all(o['id'] != cid for o in json.loads(REGISTRY.read_text())))
    r = cx('wait', cid, '--timeout', '5')
    check('wait on a gone session exits 3', r.returncode == 3, str(r.returncode))

    # Decoys untouched to the end.
    check('the decoys are still running', session(decoy['id']) and session(decoy2['id']))
    for marker in ('MARK-1', 'MARK-2', 'MARK-3', 'MARK-4', 'MARK-6', 'MARK-7', 'MARK-8', 'MARK-9'):
        check(f'{marker} never typed anywhere', nowhere(marker))

    # The skill.
    r = cx('skill', 'install')
    skill = home / '.claude/skills/cx-orchestrate/SKILL.md'
    check('skill install', r.returncode == 0 and skill.read_text() == cx('skill', 'show').stdout)
    check('skill install again is a no-op', 'up to date' in cx('skill', 'install').stderr)
    skill.write_text(skill.read_text() + '\nlocal edit\n')
    r = cx('skill', 'install')
    check('an edited skill is kept without --force', r.returncode != 0 and 'local edit' in skill.read_text())
    check('--force replaces it', cx('skill', 'install', '--force').returncode == 0
          and 'local edit' not in skill.read_text())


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
    device_env = ' '.join(f'{k}={env[k]}' for k in ('HOME', 'XDG_STATE_HOME', 'XDG_CONFIG_HOME',
                                                     'XDG_CACHE_HOME', 'TMUX_TMPDIR', 'SHELL', 'PATH'))
    tools = tmp / 'tools'
    tools.mkdir()
    (tools / 'ssh').write_text(f"""#!{sys.executable}
import os,sys
args=sys.argv[1:]
if '-F' in args:
 pos=args.index('-F');del args[pos:pos+2]
if args and args[-1]=='exec ~/.local/bin/cx helper':args[-1]={f'exec env {device_env} {HELPER} helper'!r}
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


def remote():
    D = ['-d', 'fixture']
    old = cx('shell', '--detach', *D)
    if HELPER != str(CX) and 'needs a newer cx' in old.stderr:
        check('a helper without session previews is refused', old.returncode != 0)
        check('and nothing was started there', json.loads(cx('sessions').stdout) == [], cx('sessions').stdout)
        return
    check('detach on a device', old.returncode == 0, old.stderr)
    w = json.loads(old.stdout.splitlines()[0])
    wid = w['id']
    owned = json.loads(REGISTRY.read_text())
    check('owned under the device id', any(o['id'] == wid and o['device'] == 'fixture:fixture' for o in owned))
    r = cx('send', wid, 'echo rx-$((6*7))', *D)
    check('send over ssh', r.returncode == 0, r.stderr)
    check('read over ssh', until(lambda: 'rx-42' in cx('read', wid, *D).stdout), cx('read', wid, *D).stdout)
    r = cx('wait', wid, '--quiet', '1', '--timeout', '20', *D)
    check('wait over ssh', r.returncode == 0, r.stdout + r.stderr)
    r = cx('send', wid, 'echo RMARK-1')
    check('the same id without -d is not owned here', r.returncode != 0 and 'not started' in r.stderr, r.stderr)
    decoy = json.loads(cx('new', '--directory', str(proj), '--name', 'remote-user', '--device', 'fixture').stdout)
    pipe_all()
    refused('an unowned session on the device', ['send', decoy['id'], 'echo RMARK-2', *D],
            'not started with --detach', 'RMARK-2')
    handoff = tmp / 'rh.md'
    handoff.write_text('# remote task\n')
    r = cx('claude', '--detach', '--handoff', str(handoff), *D, timeout=120)
    check('detach --handoff on a device', r.returncode == 0, r.stderr)
    cid = json.loads(r.stdout.splitlines()[0])['id']
    check('it reads the handoff', until(lambda: f'READING {handoff}' in cx('read', cid, *D).stdout, 30),
          cx('read', cid, *D).stdout)
    cx('wait', cid, '--timeout', '20', *D)
    out = tmp / 'rh2.md'
    r = cx('handoff', cid, '--out', str(out), *D, timeout=120)
    check('handoff over ssh', r.returncode == 0 and out.exists(), r.stdout + r.stderr)
    r = cx('clear', cid, '--handoff', str(out), *D, timeout=120)
    res = json.loads(r.stdout) if r.returncode == 0 else {}
    check('clear over ssh', r.returncode == 0, r.stdout + r.stderr)
    newer = HELPER == str(CX)
    check('confirmed by a new helper, unconfirmed by an old one', res.get('confirmed') is newer, str(res))
    r = cx('kill', cid, '--yes', *D)
    check('kill over ssh forgets it', r.returncode == 0
          and all(o['id'] != cid for o in json.loads(REGISTRY.read_text())), r.stderr)
    check('the device decoy is untouched', nowhere('RMARK-1') and nowhere('RMARK-2'))
    cx('kill', wid, '--yes', *D)


try:
    if SSH:
        with loopback():
            remote()
    else:
        local()
finally:
    if SOCKET.exists():
        tm('kill-server')
    shutil.rmtree(tmp, ignore_errors=True)

print(f'{len(failures)} failed' if failures else 'all passed')
sys.exit(1 if failures else 0)
