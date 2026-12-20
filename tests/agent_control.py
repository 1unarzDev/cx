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
# `claude` takes Claude's own flags: a wrapper records its argv (so a test sees --model,
# --effort, --name, --dangerously-skip-permissions) and runs bash copied as `claude`.
(tmp / 'agent').mkdir()
shutil.copy2(shutil.which('bash'), tmp / 'agent/claude')
(fake / 'claude').write_text(f'''#!/bin/sh
[ "$1" = --version ] && {{ echo "2.1.0 (fake)"; exit 0; }}
printf '%s\\n' "$@" > "$HOME/claude-argv"
case " $* " in *" --dangerously-skip-permissions "*) touch "$HOME/.bypass-run";; *) rm -f "$HOME/.bypass-run";; esac
exec {tmp}/agent/claude -i
''')
(fake / 'claude').chmod(0o755)
# The fake agent: native record (pid, procStart, sessionId, status), Claude's input row, and
# replies to the lines cx types. Marker files in HOME show Claude's startup questions
# first, drawn as Claude draws them: an arrow menu whose cursor starts on "No, exit".
(home / '.bashrc').write_text(r'''
case "$0" in *claude) ;; *) return ;; esac
menu() { # menu QUESTION YES-OPTION: exits unless the cursor is on YES when Enter comes
  sel=0
  draw() { printf '\033[2J\033[H %s\n' "$1"
    if [ $sel = 0 ]; then printf ' ❯ No, exit\n   %s\n' "$2"; else printf '   No, exit\n ❯ %s\n' "$2"; fi
    printf ' Enter to confirm · Esc to cancel\n'; }
  draw "$1" "$2"
  while IFS= read -rsn1 k; do
    case "$k" in
      $'\e') read -rsn2 r; case "$r" in '[B') sel=1;; '[A') sel=0;; esac; draw "$1" "$2";;
      '') break;;
    esac
  done
  [ $sel = 1 ] || { echo "exited at $1"; exit 1; }
  printf '\033[2J\033[H'
}
if [ -e "$HOME/login-question" ]; then echo " Select login method:"; echo " ❯ 1. Claude account"; sleep 600; fi
[ -e "$HOME/trust-question" ] && { menu "Quick safety check: Is this a project you created or one you trust?" "Yes, I trust this folder and its repository"; echo trusted; }
[ -e "$HOME/bypass-question" ] && [ -e "$HOME/.bypass-run" ] && { menu "WARNING: Claude Code running in Bypass Permissions mode" "Yes, I accept"; echo accepted; }
REC=$HOME/.claude/sessions/$$.json; mkdir -p "$HOME/.claude/sessions"
START=$(cut -d' ' -f22 /proc/$$/stat)
SID=$(cat /proc/sys/kernel/random/uuid)
# A name a person gave (`--name`, `/rename`) is recorded as Claude does: nameSource "user".
NAME=$(sed -n '/^--name$/{n;p;q}' "$HOME/claude-argv" 2>/dev/null)
rec() { nm=; [ -n "$NAME" ] && nm=$(printf ',"name":"%s","nameSource":"user"' "$NAME")
  printf '{"pid":%d,"procStart":"%s","sessionId":"%s","cwd":"%s","status":"%s"%s}' \
  $$ "$START" "$SID" "$PWD" "$1" "$nm" > "$REC.tmp" && mv "$REC.tmp" "$REC"; }
# Claude's input row (`❯` and a no-break space), drawn with room below for a wrapped
# line; a submitted line is echoed with a plain space, and the box is back while it works.
box() { printf '\n\n\n\n\033[4A\033[s\xe2\x9d\xaf\xc2\xa0'; }
rec idle; box
while IFS= read -r line; do
  printf '\033[u\033[J\xe2\x9d\xaf %s\n' "$line"
  rec busy; t=0.5
  case "$line" in
    /clear) SID=$(cat /proc/sys/kernel/random/uuid); echo "(no content)";;
    "/rename "*) NAME=${line#/rename }; echo "renamed";;
    "run: "*) eval "${line#run: }"; echo "RAN-$?";;
    /new) echo "codex-like";;
    /compact*) sleep 2; echo "Compacted: ${line#/compact}";;
    slow*) sleep 6; echo "GOT: $line";;
    "Write a handoff document to "*) p=${line#Write a handoff document to }; p=${p%% for a fresh*}
       sleep 1; printf '# handoff\nnext: finish\n' > "$p"; echo DONE;;
    "Read "*) echo "READING ${line#Read }";;
    busy-for-a-moment) echo "GOT: $line"; t=3;;
    *) echo "GOT: $line";;
  esac
  box; sleep $t; rec idle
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
    w = detach('shell', '--detach', '-n', 'worker-w')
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
    # A name selects only among sessions this caller started: the decoy shares it.
    r = cx('send', w['name'], 'echo BYNAME-$((3+4))')
    check('a name reaches the owned session', r.returncode == 0
          and until(lambda: 'BYNAME-7' in screen(wid)), r.stderr + screen(wid))
    check('never the unowned one with that name', 'BYNAME-7' not in screen(decoy['id']))
    refused('the name of an unowned session', ['send', 'user-orchestrator', 'echo MARK-3'],
            'not started with --detach', 'MARK-3')
    # Another terminal than the starter: a named worker (-n) takes its input; an unnamed
    # one is the starter's only.
    elsewhere = {'TMUX': f'{SOCKET},1,9', 'TMUX_PANE': '%99'}
    r = cx('send', wid, 'echo PEER-$((5+5))', extra=elsewhere)
    check('another terminal drives a named worker', r.returncode == 0
          and until(lambda: 'PEER-10' in screen(wid)), r.stderr + screen(wid))
    r = cx('send', 'worker-w', 'echo PEERNAME-$((6+5))', extra=elsewhere)
    check('by its name too', r.returncode == 0
          and until(lambda: 'PEERNAME-11' in screen(wid)), r.stderr + screen(wid))
    refused('another terminal than the starter (unnamed)', ['send', v['id'], 'echo MARK-4'],
            'owner-only', 'MARK-4', extra=elsewhere)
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

    # --- a fake Claude: startup questions, model flags, first prompt, context ---
    # Trust and bypass, both with the cursor on "No, exit": cx selects the option by its
    # text (a bare Enter would exit), then types the prompt.
    (home / 'trust-question').write_text('')
    (home / 'bypass-question').write_text('')
    t0 = time.monotonic()
    r = cx('claude', '--detach', '-n', 'w-model', '-m', 'claude-sonnet-5-5', '-e', 'low',
           '--prompt', 'hello MARK-10', timeout=120)
    took = time.monotonic() - t0
    t = json.loads(r.stdout.splitlines()[0]) if r.stdout else {}
    # This device answers trust itself (trust-answer-v1, tests/trust_answer_live.py): listed
    # when the detach saw the question before that answer landed.
    check('detach answers trust and bypass itself', r.returncode == 0
          and t.get('answered') in (['trust', 'bypass'], ['bypass']) and t.get('prompted') is True
          and t.get('yolo') is True, r.stdout + r.stderr)
    check('then types the first prompt', t and until(lambda: 'GOT: hello MARK-10' in screen(t['id'])),
          screen(t['id']) if t else '')
    print(f'     (detach through two questions to the prompt: {took:.1f} s)')
    argv = (home / 'claude-argv').read_text().split('\n')
    check('model, effort and name are per-session flags', all(
        f in argv for f in ('--model', 'claude-sonnet-5-5', '--effort', 'low', '--name', 'w-model',
                            '--dangerously-skip-permissions')), str(argv))
    check('no settings were written', not (home / '.claude/settings.json').exists())
    check('the launch is recorded for move', any(
        o['id'] == t.get('id') and o['model'] == 'claude-sonnet-5-5' and o['yolo']
        for o in json.loads(REGISTRY.read_text())))
    if t:
        cx('kill', t['id'], '--yes')
    # --normal: trust is still answered, nothing about bypass appears.
    r = cx('claude', '--detach', '--normal', timeout=120)
    t = json.loads(r.stdout.splitlines()[0]) if r.stdout else {}
    check('--normal: trust answered, no bypass flag', r.returncode == 0 and t.get('answered') in (['trust'], [])
          and '--dangerously-skip-permissions' not in (home / 'claude-argv').read_text(), r.stdout + r.stderr)
    if t:
        cx('kill', t['id'], '--yes')
    (home / 'trust-question').unlink()
    (home / 'bypass-question').unlink()
    # A sign-in is never answered: one JSON line with the error, nothing typed.
    (home / 'login-question').write_text('')
    r = cx('claude', '--detach', '--prompt', 'hello MARK-11', timeout=120)
    t = json.loads(r.stdout.splitlines()[0]) if r.stdout else {}
    check('a sign-in stops the launch, as JSON', r.returncode != 0 and 'sign-in' in t.get('error', '')
          and t.get('id'), r.stdout + r.stderr)
    pipe_all()
    check('nothing typed into the sign-in', nowhere('MARK-11'))
    (home / 'login-question').unlink()
    if t.get('id'):
        cx('kill', t['id'], '--yes')
    r = cx('claude', '--detach', '-m', 'opus; touch /tmp/pwned')
    check('a model that is not a plain word is refused, as JSON', r.returncode != 0
          and 'error' in json.loads(r.stdout or '{}'), r.stdout + r.stderr)

    # Several workers: the first to settle answers; --all waits for each.
    a = detach('shell', '--detach', '-n', 'wa')['id']
    b = detach('shell', '--detach', '-n', 'wb')['id']
    cx('send', b, 'sleep 4; echo B-DONE')
    r = cx('wait', 'wa', 'wb', '--quiet', '1', '--timeout', '30')
    first = json.loads(r.stdout or '{}')
    check('wait on several returns the first settled', r.returncode == 0 and first.get('id') == a
          and first.get('name') == 'wa', r.stdout + r.stderr)
    r = cx('wait', a, b, '--all', '--for', 'B-DONE', '--timeout', '10')
    both = json.loads(r.stdout or '[]')
    check('--all reports each', len(both) == 2 and both[1].get('state') == 'matched'
          and both[0].get('state') == 'timeout', r.stdout + r.stderr)
    cx('kill', a, '--yes')
    cx('kill', b, '--yes')

    handoff = tmp / 'handoff.md'
    handoff.write_text('# task\ndo the thing\n')
    c = detach('claude', '--detach', '-n', 'cw', '--handoff', str(handoff))
    cid = c['id']
    check('detach --handoff types the read prompt',
          until(lambda: f'READING {handoff} and continue from it.' in screen(cid), 30), screen(cid))
    check('the agent is seen with native status',
          until(lambda: (session(cid) or {}).get('activity') == 'idle'), str(session(cid)))
    native = lambda: (session(cid) or {}).get('conversation')
    check('its conversation id is seen', until(lambda: native() is not None), str(session(cid)))
    pipe_all()
    # This stand-in takes no bracketed paste: a line break typed into it would be Enter and
    # submit the first line alone, so a prompt of several lines is not typed at all.
    refused('a prompt of several lines into a pane that takes no paste',
            ['send', cid, 'first line\nMARK-ML second line'], 'bracketed paste', 'MARK-ML')

    # Busy: context changes are refused, from another terminal too (it is named).
    cx('send', cid, 'busy-for-a-moment')
    r = cx('clear', cid, '--discard')
    check('clear while it works is refused', r.returncode != 0 and 'needs it idle' in r.stderr, r.stderr)
    r = cx('clear', cid, '--discard', extra=elsewhere)
    check('so is a clear from another terminal', r.returncode != 0 and 'needs it idle' in r.stderr, r.stderr)
    r = cx('compact', cid, 'PEER-BUSY', extra=elsewhere)
    check('and a compact from another terminal', r.returncode != 0 and 'needs it idle' in r.stderr, r.stderr)
    cx('wait', cid, '--timeout', '20')
    check('nothing typed while it was busy', nowhere('/clear') and nowhere('PEER-BUSY'))
    # Of a named worker another terminal may send, clear and compact; never hand off
    # (or move, see remote(), or anything else).
    r = cx('handoff', cid, '--out', str(tmp / 'peer.md'), extra=elsewhere, timeout=120)
    check('handoff from another terminal is refused', r.returncode != 0
          and 'only that terminal may do this' in r.stderr and not (tmp / 'peer.md').exists(), r.stderr)
    check('and no handoff was asked for', nowhere('Write a handoff document'))
    r = cx('compact', cid, 'PEER', 'FOCUS', extra=elsewhere, timeout=120)
    check('compact from another terminal', r.returncode == 0 and 'Compacted:  PEER FOCUS' in screen(cid),
          r.stdout + r.stderr + screen(cid))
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

    replace_keeps_claude_name()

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


def replace_keeps_claude_name():
    """A Claude the user named in Claude itself (`/rename`, no -n) hands off with
    `--replace` and no -n: its successor takes that name (Claude's own `--name` too), so
    peers' messages to the name reach it. Before 0.8.26 it got Claude's AI title."""
    a = detach('claude', '--detach', str(proj))['id']
    check('the unnamed claude is idle', until(lambda: session(a) and session(a).get('activity') == 'idle', 30))
    r = cx('send', a, '/rename Coordinator Alpha')
    check('renamed in Claude', r.returncode == 0 and until(lambda: 'renamed' in screen(a)), r.stderr)
    h = tmp / 'replace-handoff.md'
    h.write_text('# handoff\n')
    out = tmp / 'replace-name.out'
    r = cx('send', a, f"run: {CX} claude --detach {proj} --handoff {h} --replace > {out} 2>&1")
    check('the replace ran inside the claude', r.returncode == 0 and until(
        lambda: 'RAN-' in screen(a), 90), r.stderr + screen(a))
    text = out.read_text() if out.exists() else ''
    res = next((json.loads(l) for l in text.splitlines() if l.startswith('{')), {})
    b = res.get('id')
    check('handed off', res.get('moved') is True, text)
    check('the successor has the name given in Claude', b and until(
        lambda: (session(b) or {}).get('name') == 'Coordinator Alpha', 20),
        str(b and session(b)))
    argv = (home / 'claude-argv').read_text().splitlines()
    check("and Claude's own name (--name)", '--name' in argv
          and argv[argv.index('--name') + 1] == 'Coordinator Alpha', str(argv))
    for sid in (b, a):
        if sid:
            cx('kill', sid, '--yes')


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
# The device's cx is the fixture's (HOME, state and tmux dir private); never the account's
# own ~/.local/bin/cx: any other remote command runs `true`.
HOSTS=('fixture',)
if '-G' not in args and '-O' not in args and '-N' not in args:
 at=max((i for i,a in enumerate(args) if a in HOSTS),default=len(args))
 cmd=' '.join(args[at+1:]);new=None
 if not cmd:pass
 elif cmd=='exec ~/.local/bin/cx helper':new={f'exec env {device_env} {HELPER} helper'!r}
 elif cmd.startswith('~/.local/bin/cx native-attach'):new={f'env {device_env} {HELPER}'!r}+cmd[len('~/.local/bin/cx'):]
 elif cmd in ('exit 0','command -v rsync >/dev/null') or args[at+1:at+3]==['rsync','--server']:pass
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
    r = cx('send', wid, 'echo RX-OWNED-$((1+1))')
    check('an owned id finds its device without -d', r.returncode == 0 and until(
        lambda: 'RX-OWNED-2' in cx('read', wid, *D).stdout), r.stderr)
    decoy = json.loads(cx('new', '--directory', str(proj), '--name', 'remote-user', '--device', 'fixture').stdout)
    pipe_all()
    refused('an unowned session on the device', ['send', decoy['id'], 'echo RMARK-2', *D],
            'not started with --detach', 'RMARK-2')
    handoff = tmp / 'rh.md'
    handoff.write_text('# remote task\n')
    r = cx('claude', '--detach', '--handoff', str(handoff), *D, timeout=120)
    check('detach --handoff on a device', r.returncode == 0, r.stderr)
    cid = json.loads(r.stdout.splitlines()[0])['id']
    # The file exists here, so it is copied there (this fixture's device shares the disk).
    check('it reads the handoff', until(lambda: 'READING /tmp/cx-in-' in cx('read', cid, *D).stdout
          and 'rh.md' in cx('read', cid, *D).stdout, 30), cx('read', cid, *D).stdout)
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
    gone = cx('wait', cid, '--timeout', '5', *D)
    check('wait on a gone session over ssh exits 3', gone.returncode == 3, gone.stdout + gone.stderr)
    check('kill over ssh forgets it', r.returncode == 0
          and all(o['id'] != cid for o in json.loads(REGISTRY.read_text())), r.stderr)
    check('the device decoy is untouched', nowhere('RMARK-2'))
    cx('kill', wid, '--yes', *D)
    if not newer:
        return

    # A local handoff goes to the device by itself, and --with files too.
    local_h = tmp / 'local-handoff.md'
    local_h.write_text('# from here\n')
    notes = tmp / 'notes.txt'
    notes.write_text('notes\n')
    r = cx('claude', '--detach', '--handoff', str(local_h), '--with', str(notes), *D, timeout=120)
    res = json.loads(r.stdout.splitlines()[0]) if r.stdout else {}
    check('a local handoff is copied to the device', r.returncode == 0 and until(
        lambda: 'READING /tmp/cx-in-' in cx('read', res['id'], *D).stdout, 30), r.stdout + r.stderr)
    # One prompt, the --with note in it (a line break would have been typed as Enter).
    check('the --with note is in the same prompt', res.get('id') and until(
        lambda: 'Copiedhereforyou' in ''.join(cx('read', res['id'], *D).stdout.split('READING', 1)[-1].split()), 10),
        res.get('id') and cx('read', res['id'], *D).stdout[-600:])
    landed = [p for p in pathlib.Path('/tmp').glob('cx-in-*-notes.txt')]
    check('--with lands next to it, checked', landed and landed[0].read_text() == 'notes\n', str(landed))
    cx('kill', res['id'], '--yes', *D)

    # cx sync: a folder's contents, then only what changed.
    src = tmp / 'sync-src'
    (src / 'sub').mkdir(parents=True)
    (src / 'a.txt').write_text('one')
    (src / 'sub/b.txt').write_text('two')
    dst = tmp / 'sync-dst'
    r = cx('sync', str(src), f'fixture:{dst}', timeout=60)
    check('sync to a device', r.returncode == 0 and (dst / 'sub/b.txt').read_text() == 'two',
          r.stdout[-300:] + r.stderr)
    (src / 'a.txt').write_text('changed')
    (dst / 'extra').write_text('x')
    r = cx('sync', str(src), f'fixture:{dst}', '--delete', timeout=60)
    check('sync again sends the change and --delete prunes', r.returncode == 0
          and (dst / 'a.txt').read_text() == 'changed' and not (dst / 'extra').exists(), r.stderr)
    r = cx('sync', str(src), str(dst))
    check('sync needs one side on a device', r.returncode != 0 and 'DEVICE:PATH' in r.stderr, r.stderr)

    # cx move: a local worker continues on the device; the old one stops only after.
    elsewhere = {'TMUX': f'{SOCKET},1,9', 'TMUX_PANE': '%99'}
    m = detach('claude', '--detach', '-n', 'mover', '--prompt', 'start MOVE-1')
    cx('wait', m['id'], '--timeout', '20')
    pipe_all()
    r = cx('move', 'mover', '--to', 'fixture', '--dir', str(proj), extra=elsewhere, timeout=120)
    check('move of a named worker from another terminal is refused', r.returncode != 0
          and 'only that terminal may do this' in r.stderr and session(m['id']) is not None, r.stdout + r.stderr)
    check('and no handoff was asked for', 'Write a handoff' not in screen(m['id']), screen(m['id']))
    r = cx('move', 'mover', '--to', 'fixture', '--dir', str(proj), timeout=300)
    steps = [json.loads(l) for l in r.stdout.splitlines() if l.startswith('{')]
    names = [s.get('step') for s in steps]
    check('move runs handoff, copy, start, stop', r.returncode == 0
          and names == ['handoff', 'copied', 'started', 'stopped'], r.stdout + r.stderr)
    new = next((s for s in steps if s.get('step') == 'started'), {})
    check('the new one keeps the name and reads the handoff', new.get('name') == 'mover' and until(
        lambda: 'READING /tmp/cx-in-' in cx('read', new['id'], *D).stdout, 30), str(new))
    check('the old one is stopped', session(m['id']) is None)
    reg = {o['id']: o for o in json.loads(REGISTRY.read_text())}
    check('and the new one is still named', reg.get(new.get('id'), {}).get('named') is True, str(reg))
    # Another terminal reaches it by bare id, as by name, with no -d.
    r = cx('send', new.get('id', 'none'), 'PEER-MOVED-ID', extra=elsewhere)
    check('a moved named worker takes a send from another terminal by id', r.returncode == 0 and until(
        lambda: 'GOT: PEER-MOVED-ID' in cx('read', new['id'], *D).stdout), r.stderr)
    if new.get('id'):
        cx('kill', new['id'], '--yes', *D)
    # An unnamed worker moved stays unnamed: its derived name is not passed as -n.
    u = detach('claude', '--detach', '--prompt', 'start MOVE-2')
    cx('wait', u['id'], '--timeout', '20')
    r = cx('move', u['id'], '--to', 'fixture', '--dir', str(proj), timeout=300)
    steps = [json.loads(l) for l in r.stdout.splitlines() if l.startswith('{')]
    moved = next((s for s in steps if s.get('step') == 'started'), {})
    check('an unnamed worker moves', r.returncode == 0 and moved.get('id'), r.stdout + r.stderr)
    reg = {o['id']: o for o in json.loads(REGISTRY.read_text())}
    check('and stays unnamed', reg.get(moved.get('id'), {}).get('named') is False, str(reg))
    pipe_all()
    r = cx('send', moved.get('id', 'none'), 'PEER-UNNAMED', *D, extra=elsewhere)
    check('another terminal still cannot send to it', r.returncode != 0 and 'owner-only' in r.stderr, r.stderr)
    check('nothing reached it', nowhere('PEER-UNNAMED'))
    if moved.get('id'):
        cx('kill', moved['id'], '--yes', *D)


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
