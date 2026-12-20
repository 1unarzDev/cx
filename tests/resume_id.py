#!/usr/bin/env python3
"""`cx claude|codex --resume-id ID`, in tests/isolate.sh with a private HOME, state and
tmux dir. A fake Claude (bash copied as `claude`) logs its argv and writes Claude's native
session record with the resumed id, as a real one does, so cx sees which conversation runs.

Refused, exit 1, nothing started: an id with shell characters, an id with no transcript in
the folder's project directory, a Codex id it has no rollout for, a conversation kept by a
design account (it names --account), and a conversation still running outside cx (Claude's
live session record for a live process, in the default config or a design account's). A
Claude launched with --resume ID that has moved on to another conversation does not
block. Resumed: `claude --resume ID` exactly (never --continue), the JSON line has
"resumed". Again while it runs: the same session, "already_open": true, no second agent;
also for a cx session running under a design account (`cdesign`, its live record in that
account's config).

  python tests/resume_id.py [path/to/cx]
"""
import json, os, pathlib, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import isolation  # noqa: E402

isolation.isolate()
ROOT = pathlib.Path(__file__).resolve().parent.parent
CX = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / 'target/debug/cx').resolve()
tmp = pathlib.Path(tempfile.mkdtemp(prefix='cx-ri-', dir='/tmp'))  # short: sun_path
home, fake, proj = tmp / 'home', tmp / 'bin', tmp / 'home/proj'
for d in (home, fake, proj, tmp / 'tmux', tmp / 'agent'):
    d.mkdir(parents=True, exist_ok=True)
ARGV = tmp / 'argv.log'
shutil.copy2(shutil.which('bash'), tmp / 'agent/claude')
(fake / 'claude').write_text(f'''#!/bin/sh
[ "$1" = --version ] && {{ echo "2.1.0 (fake)"; exit 0; }}
echo "$*" >> {ARGV}
export FAKE_SID=""
[ "$1" = --resume ] && export FAKE_SID="$2"
exec {tmp}/agent/claude -i
''')
(fake / 'claude').chmod(0o755)
# `cdesign @acct ARGS`: Claude with that account's config, as the real wrapper runs it.
(fake / 'cdesign').write_text('''#!/bin/sh
acct=${1#@}; shift
CLAUDE_CONFIG_DIR="$HOME/.claude-design/$acct" exec claude "$@"
''')
(fake / 'cdesign').chmod(0o755)
(home / '.bashrc').write_text(r'''
case "$0" in *claude) ;; *) return ;; esac
SESS=${CLAUDE_CONFIG_DIR:-$HOME/.claude}/sessions; REC=$SESS/$$.json; mkdir -p "$SESS"
START=$(cut -d' ' -f22 /proc/$$/stat)
SID=${FAKE_SID:-$(cat /proc/sys/kernel/random/uuid)}
printf '{"pid":%d,"procStart":"%s","sessionId":"%s","cwd":"%s","status":"idle"}' \
  $$ "$START" "$SID" "$PWD" > "$REC.tmp" && mv "$REC.tmp" "$REC"
printf '> '
while IFS= read -r line; do echo "GOT: $line"; printf '> '; done
exit
''')
env = dict(os.environ, HOME=str(home), XDG_STATE_HOME=str(home / '.local/state'),
           XDG_CONFIG_HOME=str(home / '.config'), XDG_CACHE_HOME=str(home / '.cache'),
           TMUX_TMPDIR=str(tmp / 'tmux'), SHELL='/bin/sh', TERM='xterm-256color',
           PATH=f"{fake}:{os.environ.get('PATH', '/usr/bin:/bin')}")
env.pop('TMUX', None)
env.pop('TMUX_PANE', None)
env.pop('CLAUDE_CONFIG_DIR', None)
env.pop('CODEX_HOME', None)
SOCKET = home / '.local/state/cx/managed.sock'
failures = []
PROCS = []  # killed in finally, whatever fails
ID = '5f0c2a7e-1b9d-4c3e-8a6f-2d4b7e9c1a03'
DESIGN_ID = '9b1e4d27-6c03-4f8a-b2d5-0e7a3c9f4b16'


def check(name, ok, detail=''):
    print(('ok   ' if ok else 'FAIL ') + name + (f'  ({detail})' if detail and not ok else ''))
    if not ok:
        failures.append(name)


def cx(*args, timeout=120):
    return subprocess.run([str(CX), *args], env=env, cwd=proj, capture_output=True, text=True,
                          timeout=timeout)


def last_json(r):
    try:
        return json.loads(r.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        return {}


def launches():
    return ARGV.read_text().splitlines() if ARGV.exists() else []


def start_of(pid):
    stat = pathlib.Path(f'/proc/{pid}/stat').read_text()
    return stat[stat.rfind(')') + 2:].split()[19]


def refused(name, args, says):
    r = cx(*args)
    out = last_json(r)
    check(f'{name}: exit 1 with the reason', r.returncode == 1 and says in (out.get('error') or ''),
          r.stdout + r.stderr)
    check(f'{name}: nothing started', launches() == [], str(launches()))
    if out.get('id'):  # a wrongly started session must not answer the next case
        cx('kill', out['id'], '--yes')


def run():
    refused('an id with shell characters', ['claude', '--resume-id', 'abcdefgh;touch x', '--detach', str(proj)],
            'conversation id')
    refused('no transcript in this folder', ['claude', '--resume-id', ID, '--detach', str(proj)],
            f'no Claude conversation {ID}')
    refused('codex without that rollout', ['codex', '--resume-id', ID, '--detach', str(proj)],
            f'no Codex conversation {ID}')
    r = cx('shell', '--resume-id', ID, str(proj))
    check('a shell has no --resume-id', r.returncode != 0, r.stdout + r.stderr)

    name = ''.join(c if c.isalnum() else '-' for c in str(proj.resolve()))
    d = home / '.claude-design/acct1/projects' / name / f'{DESIGN_ID}.jsonl'
    d.parent.mkdir(parents=True)
    d.write_text(json.dumps({'type': 'ai-title', 'aiTitle': 'Design work'}) + '\n')
    refused('a design account\'s conversation', ['claude', '--resume-id', DESIGN_ID, '--detach', str(proj)],
            '--account acct1')

    t = home / '.claude/projects' / name / f'{ID}.jsonl'
    t.parent.mkdir(parents=True)
    t.write_text(json.dumps({'type': 'ai-title', 'aiTitle': 'Orca assets handoff'}) + '\n')
    # The same conversation still running outside cx: Claude's own live record of it,
    # in the default config and in a design account's.
    for where in ('.claude/sessions', '.claude-design/acct1/sessions'):
        outside = subprocess.Popen(['sleep', '600'])
        rec = home / where / f'{outside.pid}.json'
        try:
            rec.parent.mkdir(parents=True, exist_ok=True)
            rec.write_text(json.dumps({'pid': outside.pid, 'procStart': start_of(outside.pid),
                                       'sessionId': ID, 'cwd': str(proj), 'status': 'idle'}))
            refused(f'still running outside cx ({where})',
                    ['claude', '--resume-id', ID, '--detach', str(proj)], 'still running')
        finally:
            outside.kill()
            outside.wait()
            rec.unlink(missing_ok=True)
    # Ended: a Claude launched with `--resume ID` that has since moved to another
    # conversation (its live record says so) does not block it.
    moved_bin = tmp / 'moved/claude'
    moved_bin.parent.mkdir()
    shutil.copy2(shutil.which('bash'), moved_bin)
    moved = subprocess.Popen([str(moved_bin), '-c', 'sleep 600; :', '--resume', ID])
    PROCS.append(moved)
    moved_rec = home / '.claude/sessions' / f'{moved.pid}.json'
    time.sleep(0.2)
    moved_rec.write_text(json.dumps({'pid': moved.pid, 'procStart': start_of(moved.pid),
                                     'sessionId': DESIGN_ID, 'cwd': str(proj), 'status': 'idle'}))
    r = cx('claude', '--resume-id', ID, '--detach', str(proj))
    out = last_json(r)
    check('a Claude that moved on does not block', 'still running' not in (out.get('error') or ''),
          r.stdout + r.stderr)
    check('resumed: exit 0, JSON with "resumed"', r.returncode == 0 and out.get('resumed') == ID
          and out.get('id'), r.stdout + r.stderr)
    first = out.get('id')
    end = time.monotonic() + 20
    while time.monotonic() < end and not launches():
        time.sleep(0.2)
    check('the agent ran `claude --resume ID` exactly', len(launches()) == 1
          and launches()[0].split()[:2] == ['--resume', ID]
          and '--continue' not in launches()[0], str(launches()))
    # Once cx sees that conversation running, a second resume is that session.
    end = time.monotonic() + 30
    seen = False
    while time.monotonic() < end and not seen:
        listing = json.loads(cx('sessions', '--json').stdout or '[]')
        seen = any(s.get('id') == first and s.get('conversation') == ID for s in listing)
        time.sleep(0.5)
    check('the listing shows the conversation id', seen)
    r = cx('claude', '--resume-id', ID, '--detach', str(proj))
    out = last_json(r)
    check('again: the same session, already_open', r.returncode == 0 and out.get('id') == first
          and out.get('already_open') is True and out.get('resumed') == ID, r.stdout + r.stderr)
    check('again: no second agent', len(launches()) == 1, str(launches()))
    if first:
        cx('kill', first, '--yes')
    moved.kill()
    moved.wait()
    moved_rec.unlink(missing_ok=True)

    # A cx session running the design account's conversation (its live record is in
    # ~/.claude-design/acct1/sessions): resuming it again attaches to that session.
    (home / '.claude-design/acct1/.credentials.json').write_text('{}')
    design = ['claude', '--account', 'acct1', '--resume-id', DESIGN_ID, '--detach', str(proj)]
    r = cx(*design)
    out = last_json(r)
    check('design account: resumed', r.returncode == 0 and out.get('resumed') == DESIGN_ID
          and out.get('id'), r.stdout + r.stderr)
    first = out.get('id')
    end = time.monotonic() + 30
    seen = False
    while time.monotonic() < end and not seen:
        listing = json.loads(cx('sessions', '--json').stdout or '[]')
        seen = any(s.get('id') == first and s.get('conversation') == DESIGN_ID for s in listing)
        time.sleep(0.5)
    check('design account: the listing shows the conversation id', seen)
    r = cx(*design)
    out = last_json(r)
    check('design account: again the same session, already_open', r.returncode == 0
          and out.get('id') == first and out.get('already_open') is True, r.stdout + r.stderr)
    check('design account: no second agent', len(launches()) == 2, str(launches()))
    if first:
        cx('kill', first, '--yes')


try:
    run()
finally:
    for p in PROCS:
        p.kill()
    if SOCKET.exists():
        subprocess.run(['tmux', '-S', str(SOCKET), 'kill-server'], env=env, capture_output=True)
    shutil.rmtree(tmp, ignore_errors=True)

print(f'{len(failures)} failed' if failures else 'all passed')
sys.exit(1 if failures else 0)
