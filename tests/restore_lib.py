"""What tests/restore.py and tests/restore_loss.py share: a private home, a fake Claude
and the managed tmux server that is killed in place of the device restarting."""
import json, os, pathlib, shutil, subprocess, sys, tempfile, time

CX = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else 'target/debug/cx').resolve()
tmp = pathlib.Path(tempfile.mkdtemp(prefix='cx-restore-'))
home, work, fake = tmp / 'home', tmp / 'work', tmp / 'bin'
for d in (home, work, fake, tmp / 'tmux'):
    d.mkdir(mode=0o700)
CONV = '1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed'
# A fake Claude: writes the session record and transcript the real one does, and what it
# was started with. `busy` in its prompt leaves it at work.
(fake / 'claude').write_text(r'''#!/bin/bash
case "$1" in --version|-v) echo "2.1.354 (Claude Code)"; exit;; esac
printf '%s\n' "$@" >> "$HOME/argv"; echo "in $PWD" >> "$HOME/argv"; echo -- >> "$HOME/argv"
SID=@CONV@; [ -f "$HOME/next" ] && SID=$(cat "$HOME/next")
while [ $# -gt 0 ]; do [ "$1" = --resume ] && SID=$2; shift; done
P=$HOME/.claude/projects/$(pwd -P | sed 's/[^A-Za-z0-9]/-/g')
mkdir -p "$P" "$HOME/.claude/sessions"
T=$(sed 's/.*) //' /proc/$$/stat | cut -d' ' -f20)
rec() { printf '{"pid":%s,"sessionId":"%s","cwd":"%s","startedAt":1,"procStart":"%s","version":"2.1.354","kind":"interactive","entrypoint":"cli","status":"%s"}' \
  $$ $SID "$PWD" "$T" "$1" > "$HOME/.claude/sessions/$$.json"; }
printf '{"type":"user","message":{"role":"user","content":"hi"},"sessionId":"%s","cwd":"%s"}\n' $SID "$PWD" >> "$P/$SID.jsonl"
rec idle; printf '\xe2\x9d\xaf\xc2\xa0'
if [ -f "$HOME/broken" ]; then sleep 5; echo "login failed"; exit 1; fi
while IFS= read -r l; do case "$l" in *restart*soon*|*'about to restart'*) rec idle;; *busy*) rec busy;; *serve*) rec shell;; *wake*) rec busy; sleep 4; rec idle;;
 go\ *) cd "${l#go }"; rec idle;; hide*) echo '{' > "$HOME/.claude/sessions/$$.json";; esac; echo "GOT $l"; printf '\xe2\x9d\xaf\xc2\xa0'; done
'''.replace('@CONV@', CONV))
(fake / 'claude').chmod(0o755)
env = {k: v for k, v in os.environ.items() if k not in ('TMUX', 'TMUX_PANE', 'CX_MANAGED_SESSION')}
env.update(HOME=str(home), XDG_STATE_HOME=str(home / '.local/state'), XDG_CONFIG_HOME=str(home / '.config'),
           TMUX_TMPDIR=str(tmp / 'tmux'), SHELL='/bin/bash', TERM='xterm-256color',
           PATH=f"{fake}:{os.environ['PATH']}")
(home / '.bash_profile').write_text(f'PATH={fake}:$PATH\nPS1="$ "\nHISTFILE=$HOME/hist\n')
SOCKET = home / '.local/state/cx/managed.sock'
STORE = home / '.local/state/cx/restore'
failures = []


def check(name, ok, detail=''):
    print(('ok   ' if ok else 'FAIL ') + name + ('' if ok else f'  ({str(detail)[:900]})'), flush=True)
    if not ok:
        failures.append(name)


def cx(*a, timeout=60):
    return subprocess.run([str(CX), *a], env=env, cwd=work, capture_output=True, text=True, timeout=timeout)


def tm(*a):
    return subprocess.run(['tmux', '-S', str(SOCKET), *a], env=env, capture_output=True, text=True).stdout


def until(cond, seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        if cond():
            return True
        time.sleep(.1)
    return bool(cond())


def sessions():
    return {s['id']: s for s in json.loads(cx('sessions').stdout or '[]') if not s['external']}


def lost():
    return {l['id']: l for l in json.loads(cx('restore', '--json').stdout or '[]')}


def screen(sid):
    return tm('capture-pane', '-p', '-S', '-', '-t', f'={sid}:')


def restart():
    """The device goes down: saved, then every session gone at once."""
    r = cx('restore', '--save')
    check('saved', r.returncode == 0, r.stdout + r.stderr)
    tm('kill-server')
    until(lambda: not tm('list-sessions'), 5)


def new(provider, *a):
    r = cx(provider, '--detach', str(work), *a)
    check(f'{provider} started', r.returncode == 0, r.stdout + r.stderr)
    return json.loads(r.stdout.splitlines()[-1])['id']


def finish():
    tm('kill-server')
    shutil.rmtree(tmp, ignore_errors=True)
    print(f'{len(failures)} failed' if failures else 'all passed')
    sys.exit(1 if failures else 0)
