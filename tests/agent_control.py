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
import contextlib, json, os, pathlib, shutil, socket, subprocess, sys, tempfile, threading, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import isolation  # noqa: E402

isolation.isolate()
ROOT = pathlib.Path(__file__).resolve().parent.parent
ARGS = [a for a in sys.argv[1:]]
SSH = '--ssh' in ARGS
CYCLE = '--cycle' in ARGS  # only the context cycles and hand-overs (local_cycles)
LOST = '--lost' in ARGS  # only a self-clear whose /clear was lost (local_lost)
COMPACT = '--compact' in ARGS  # only compact and resume while subagents run (local_compact)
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
# The conversation id, also in a file the fake's background jobs read (`newsid`).
newsid() { SID=$(cat /proc/sys/kernel/random/uuid); printf '%s' "$SID" > "$HOME/fake-sid-$$"; }
newsid
# A name a person gave (`--name`, `/rename`) is recorded as Claude does: nameSource "user";
# one a hook gave (`sessionTitle`): "hook". The names before it are kept in formerNames.
NAME=$(sed -n '/^--name$/{n;p;q}' "$HOME/claude-argv" 2>/dev/null); SRC=user; FORMER=
# Started with the name of another live one, Claude (2.1.358) adds two words to its own.
[ -n "$NAME" ] && for r in "$HOME"/.claude/sessions/*.json; do
  p=${r##*/}; p=${p%.json}
  if [ "$p" != $$ ] && [ -d "/proc/$p" ] && grep -q "\"name\":\"$NAME\"" "$r"; then NAME="$NAME-soft-gem"; SRC=collision; break; fi
done
rec() { nm=; [ -n "$NAME" ] && nm=$(printf ',"name":"%s","nameSource":"%s","formerNames":[%s]' "$NAME" "$SRC" "${FORMER#,}")
  printf '{"pid":%d,"procStart":"%s","sessionId":"%s","cwd":"%s","status":"%s"%s}' \
  $$ "$START" "$SID" "$PWD" "$1" "$nm" > "$REC.tmp" && mv "$REC.tmp" "$REC"; }
# Claude's input row (`❯` and a no-break space), drawn with room below for a wrapped
# line; a submitted line is echoed with a plain space, and the box is back while it works.
box() { printf '\n\n\n\n\033[4A\033[s\xe2\x9d\xaf\xc2\xa0'; }
# Claude's own log (projects/*/<session id>.jsonl), written once ~/fake-log exists: the
# prompts it took, its tool calls and results (AskUserQuestion's answer too), its words.
logj() { [ -e "$HOME/fake-log" ] || return 0; mkdir -p "$HOME/.claude/projects/-proj"
  printf '%s\n' "$1" >> "$HOME/.claude/projects/-proj/$SID.jsonl"; }
esc() { local v=${1//\\/\\\\}; printf '%s' "${v//\"/\\\"}"; }
now() { date -u +%Y-%m-%dT%H:%M:%S.000Z; }
prompt() { logj "{\"type\":\"user\",\"timestamp\":\"$(now)\",\"message\":{\"content\":\"$(esc "$1")\"}}"; }
said() { logj "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"$(esc "$1")\"}]}}"; }
tool() { logj "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"$1\",\"name\":\"$2\",\"input\":{\"command\":\"x\"}}]}}"; }
result() { logj "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"$1\",\"content\":\"$(esc "$2")\"}]}}"; }
# A slash command, logged as Claude logs it (its own bookkeeping, not a prompt).
cmd() { n=${1%% *}; a=; [ "$n" != "$1" ] && a=${1#* }
  logj "{\"type\":\"user\",\"message\":{\"content\":\"<command-name>$(esc "$n")</command-name>\\n<command-message>${n#/}</command-message>\\n<command-args>$(esc "$a")</command-args>\"}}"; }
# Background subagents (Claude Code 2.1.353, seen live): while they run, Claude's record
# says busy even with its turn over; the turn's end shows the spinner row
# `✻ Waiting for N background agent(s) to finish` over the box (not after a /clear or a
# /compact, until a turn ends), and
# the status line has no `esc to interrupt`. `bgstart WHAT SECS`: they run SECS seconds.
BG=$HOME/bg-on-$$
bgstart() { printf '%s' "$1" > "$BG"; local gen=$RANDOM; printf '%s' $gen > "$BG.gen"
  ( sleep "$2"; [ "$(cat "$BG.gen")" = $gen ] || exit 0; rm -f "$BG"
    [ -e "$HOME/in-turn-$$" ] || { SID=$(cat "$HOME/fake-sid-$$"); rec idle; } ) & }
bgbox() { [ "$1" = spin ] && [ ! -e "$HOME/no-wait-row" ] && printf '\n\xe2\x9c\xbb Waiting for %s to finish\n' "$(cat "$BG" 2>/dev/null)"
  # An update waiting: Claude Code 2.1.355's notice, right-aligned over the box.
  [ -e "$HOME/update-notice" ] && printf '%36s\xe2\x9c\x94 Update installed \xc2\xb7 Restart to update' ''
  printf '\n────\n\n\n\n\n\n\n\033[6A\033[s\xe2\x9d\xaf\xc2\xa0\n────\n  ⏵⏵ bypass permissions on · ← 3 agents · ↓ to manage\n\n  ◯ general-purpose  sleeper  5s\n\033[u\033[2C'; }
rec idle; box
while IFS= read -r line; do
  printf '\033[u\033[J\xe2\x9d\xaf %s\n' "$line"
  touch "$HOME/in-turn-$$"; rec busy; t=0.5; nosaid=
  # A person's words met cx's /clear in the box (seen live 12-23): it went in as part of
  # their message; `drop-clear`: it was lost with nothing logged.
  [ "$line" = /clear ] && [ -e "$HOME/swallow-clear" ] && { mv "$HOME/swallow-clear" "$HOME/swallowed"; line="light well/clear"; }
  [ "$line" = /clear ] && [ -e "$HOME/drop-clear" ] && { mv "$HOME/drop-clear" "$HOME/dropped"; echo DROPPED; box; rec idle; continue; }
  case "$line" in /clear|/compact*) ;; /*) cmd "$line";; *) prompt "$line";; esac
  case "$line" in
    /clear) # A turn that began right before it ran first: only in the old log.
       [ -e "$HOME/at-clear" ] && { rm "$HOME/at-clear"; prompt "and in time for noon"; said "By noon, then."; }
       # The session ends before a new conversation begins.
       [ -e "$HOME/end-at-clear" ] && { box; rec idle; sleep 8; exit 0; }
       newsid; cmd /clear; echo "(no content)";;
    "/goal "*) echo "GOAL-SET: ${line#/goal }";;
    # Its turn ends with a background subagent running (`cx clear ID` meets it so).
    "bgwait "*) tool t9 Agent; result t9 "Async agent launched"; said "LAUNCHED"
       bgstart "1 background agent" "${line#bgwait }";;
    # The same once it answered a background command's report: no spinner row (seen live).
    "bgnote "*) tool t9 Agent; result t9 "Async agent launched"; said "NOTED"; echo NOTED
       bgstart "1 background agent" "${line#bgnote }";;
    "/rename "*|"/hookname "*) [ -n "$NAME" ] && FORMER="$FORMER,{\"name\":\"$NAME\",\"until\":1}"
       SRC=user; case "$line" in /hook*) SRC=hook;; esac; NAME=${line#/* }; echo "renamed to $NAME";;
    # Claude's box shows while it works, so --replace's safe point sees it.
    "run: "*) printf '────\n\xe2\x9d\xaf\xc2\xa0\n────\n'; eval "${line#run: }"; echo "RAN-$?";;
    /new) echo "codex-like";;
    # Logged as Claude Code 2.1.353 logs it (seen live): only once it is done, its
    # boundary, the summary (a user entry), then the command; nothing said after. ESC: a
    # person's Esc while it compacts (its spinner and `esc to interrupt` drawn): nothing
    # logged (Claude also puts /compact back in the box, which this fake leaves empty).
    # EMPTY: nothing to compact, the command logged with no summary.
    /compact*ESC*) printf '\xe2\x9c\xbd Compacting conversation\xe2\x80\xa6\n────\n\xe2\x9d\xaf\xc2\xa0\n────\n  ⏵⏵ bypass permissions on · esc to interrupt\n'
       sleep 2; printf '\033[5A\r\033[J'; nosaid=1; echo "Interrupted compact";;
    # REPORT: done, and a subagent's report then starts a long turn (at work 20 s).
    /compact*REPORT*) sleep 1; logj '{"type":"system","subtype":"compact_boundary","content":"Conversation compacted"}'
       logj '{"type":"user","isCompactSummary":true,"message":{"content":"This session is being continued from a previous conversation"}}'
       cmd "$line"; echo "Compacted: ${line#/compact}"
       prompt "<task-notification>W7 finished</task-notification>"
       printf '────\n\xe2\x9d\xaf\xc2\xa0\n────\n  ⏵⏵ bypass permissions on · esc to interrupt\n'
       sleep 20; printf '\033[4A\r\033[J'; echo "W7 noted";;
    /compact*EMPTY*) cmd "$line"; nosaid=1
       logj '{"type":"system","subtype":"local_command","content":"<local-command-stdout>Not enough messages to compact.</local-command-stdout>"}'
       echo "Not enough messages to compact.";;
    /compact*) sleep 2; logj '{"type":"system","subtype":"compact_boundary","content":"Conversation compacted"}'
       logj '{"type":"user","isCompactSummary":true,"message":{"content":"This session is being continued from a previous conversation"}}'
       cmd "$line"; nosaid=1; echo "Compacted: ${line#/compact}";;
    slow*) sleep 6; echo "GOT: $line";;
    "Write a handoff document to "*) p=${line#Write a handoff document to }; p=${p%% for a fresh*}
       sleep 1; printf '# handoff\nnext: finish\n' > "$p"; echo DONE;;
    "Read "*) echo "READING ${line#Read }";;
    # The agent cycles its own context as its last action (`cx clear --self`), then its
    # turn goes on a while; MODE leaves a question dialog or a /btw side chat open after.
    # A --replace while its status line counts a background shell: it hands off, and its own
    # `cx exit` waits: refused with the shell on its screen, ending it once that is gone.
    "replacebg "*) printf '────\n\xe2\x9d\xaf\xc2\xa0\n────\n  ⏵⏵ bypass permissions on · 1 shell, 1 monitor · esc to interrupt\n'
       @CX@ claude --detach --replace --handoff "${line#replacebg }" > "$HOME/replace.out" 2>&1
       echo "RC $?" >> "$HOME/replace.out"
       if [ -e "$HOME/bg-force" ]; then @CX@ exit --force > "$HOME/exit-bg.out" 2>&1; sleep 30; fi
       @CX@ exit > "$HOME/exit-bg.out" 2>&1; echo "RC $?" >> "$HOME/exit-bg.out"
       printf '\033[2J\033[H────\n\xe2\x9d\xaf\xc2\xa0\n────\n  ⏵⏵ bypass permissions on · esc to interrupt · ← 3 agents\n\n  ● main\n  ◯ general-purpose  Reviewing   37s\n'
       @CX@ exit > "$HOME/exit-agent.out" 2>&1; echo "RC $?" >> "$HOME/exit-agent.out"
       printf '\033[2J\033[H  Select model\n  1. Default\n'
       @CX@ exit > "$HOME/exit-hidden.out" 2>&1; echo "RC $?" >> "$HOME/exit-hidden.out"
       until [ -e "$HOME/bg-done" ]; do sleep 0.2; done
       printf '\033[2J\033[H────\n\xe2\x9d\xaf\xc2\xa0\n────\n  ⏵⏵ bypass permissions on\n'
       @CX@ exit > "$HOME/exit-done.out" 2>&1; echo "RC $?" >> "$HOME/exit-done.out"; sleep 30;;
    # MODE cancel withdraws it in the same turn; resume moves the pane to another
    # conversation (as /resume does) while it waits.
    "replacedraft") printf '────\n\xe2\x9d\xaf\xc2\xa0half a thought\n────\n'
       ( @CX@ claude --detach --replace --prompt REPLACED-DRAFT > "$HOME/replace.out" 2>&1
         echo "RC $?" >> "$HOME/replace.out" ) &
       sleep 4; printf '\033[2A\r\033[K\xe2\x9d\xaf\xc2\xa0\n\n'; wait;;
    "selfclear "*) set -- ${line#selfclear }; f=$1; mode=${2:-}; secs=${3:-}; hold=${4:-}
       t0=${EPOCHREALTIME/./}; tool t1 Bash; pause=; case "$mode" in late|clearreport) pause=4;; esac
       set -- clear --self --handoff "$f"
       [ "$mode" = goal ] && set -- "$@" --prompt "/goal Continue from the handoff GOAL-MARK"
       CX_TEST_SELF_CLEAR_SECS=$secs CX_TEST_SELF_CLEAR_DIALOG_SECS=$hold \
         CX_TEST_SELF_CLEAR_PAUSE=$pause CX_TEST_SELF_CLEAR_PERSON_SECS=15 \
         @CX@ "$@" > "$HOME/selfclear.out" 2>&1
       took=$(( (${EPOCHREALTIME/./} - t0) / 1000 ))
       result t1 "pending"
       [ "$mode" = twice ] && @CX@ clear --self --handoff "$f" >> "$HOME/selfclear.out" 2>&1
       [ "$mode" = cancel ] && { @CX@ clear --self --cancel; @CX@ clear --self --status; } >> "$HOME/selfclear.out" 2>&1
       # Last, so a reader that waits for it also sees the second call's answer.
       echo "TOOK-MS $took" >> "$HOME/selfclear.out"
       [ "$mode" = resume ] && { newsid; said "resumed another"; }
       sleep 3; echo TURN-OVER
       SC=$HOME/.local/state/cx/self-clear.json
       case "$mode" in
         # A person's prompt in the window between the waiter's last look and its first key
         # (the test pause stands in for a wait on someone typing): taken, and worked on.
         late) ( until grep -q 'history saved' "$SC" 2>/dev/null; do sleep 0.05; done
                 prompt "LATE-PROMPT from the person"; rec busy; sleep 6; said "late done"; rec idle ) &;;
         # A subagent's report just after the turn: the old conversation takes it in.
         report) ( sleep 1; rec busy; prompt "<task-notification>W1 finished</task-notification>"
                   sleep 2; said "W1 noted"; rec idle ) &;;
         # Reports every few seconds for a while, each a short turn; then quiet.
         chatty) ( for i in 1 2 3 4 5 6; do sleep 2.5; SID=$(cat "$HOME/fake-sid-$$"); rec busy
                     prompt "<task-notification>W$i finished</task-notification>"; sleep 0.5
                     said "W$i noted"; rec idle; done ) &;;
         # Its turn over with subagents running (2 of them for bgdraft); bgpending: a call
         # still waits for its result, so the turn is not over.
         bgagain) tool t2 Agent; result t2 "Async agent launched"; said "LAUNCHED"
             bgstart "1 background agent" 45
             ( sleep 3; prompt "<task-notification><summary>Agent W is working again</summary></task-notification>" ) &;;
         bg) tool t2 Agent; result t2 "Async agent launched"; said "LAUNCHED"
             bgstart "1 background agent" 45;;
         bgdraft) tool t2 Agent; result t2 "Async agent launched"; said "LAUNCHED"
                  bgstart "2 background agents" 40;;
         # The same, and a subagent's report lands in the new conversation right after
         # /clear, in the waiter's pause before the handoff prompt: a turn of its own.
         clearreport) tool t2 Agent; result t2 "Async agent launched"; said "LAUNCHED"
             bgstart "1 background agent" 60
             ( until grep -q 'typing the handoff prompt' "$SC" 2>/dev/null; do sleep 0.05; done
               sleep 1; SID=$(cat "$HOME/fake-sid-$$"); rec busy
               printf '\033[u\033[J'; echo REPORT-W9-START
               prompt "<task-notification>W9 finished</task-notification>"; sleep 6
               said "W9 noted"; echo REPORT-W9-DONE; bgbox spin; rec busy ) &;;
         bgpending) tool t2 Agent; result t2 "Async agent launched"; tool t3 Bash; nosaid=1
                    bgstart "1 background agent" 20;;
         # A cancel once /clear is being typed, or was: too late.
         latecancel) ( until grep -Eq '"state": *"clear' "$SC" 2>/dev/null; do sleep 0.05; done
                       @CX@ clear --self --cancel > "$HOME/latecancel.out" 2>&1
                       echo "RC $?" >> "$HOME/latecancel.out" ) &;;
         ask) printf '────\n  Ask · Color\n  Pick a color\n  ❯ 1. Red\n    2. Blue\n'
              printf '  ↑/↓ to navigate · enter to select · esc to cancel\n'
              rec waiting; IFS= read -r ans; echo "ANSWER: $ans"
              tool q1 AskUserQuestion
              logj "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"q1\",\"content\":\"$ans\"}]},\"toolUseResult\":{\"questions\":[{\"question\":\"Pick a color\"}],\"answers\":{\"Pick a color\":\"$ans\"}}}";;
         btw) rec idle; printf '\n▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔\n  /btw a side question\n\n    an answer\n\n'
              printf '  c to copy · f to fork · esc to close\n'
              IFS= read -rsn1 k; printf '\033[7A\r\033[J' # closed: gone from the screen
              [ "$k" = $'\e' ] && echo BTW-CLOSED || echo "BTW-GOT: $k";;
       esac;;
    busy-for-a-moment) echo "GOT: $line"; t=3;;
    *) echo "GOT: $line";;
  esac
  [ -n "$nosaid" ] || said "done"
  if [ -e "$BG" ]; then case "$line" in /clear|/compact*|bgnote*) bgbox;; *) bgbox spin;; esac; rec busy
  else
    # The person goes on typing as soon as the box is back.
    [ -e "$HOME/draft-after" ] && [ -e "$HOME/swallowed" ] && { mv "$HOME/draft-after" "$HOME/draft-typed"
      ( sleep 0.2; tmux send-keys -t "$TMUX_PANE" -l 'and one more' ) & }
    box; sleep $t; rec idle
  fi
  rm -f "$HOME/in-turn-$$"
done
exit
'''.replace('@CX@', str(CX)))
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


def helper(op, args):
    """One request to cx's helper, as the viewer makes it."""
    ask = json.dumps(dict(version=1, id='ask', op=dict(op=op, args=args))).encode()
    r = subprocess.run([str(CX), 'helper'], input=b'CX1 %d\n' % len(ask) + ask, env=env, cwd=proj,
                       capture_output=True, timeout=60)
    return json.loads(r.stdout.split(b'\n', 1)[1])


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
    # (Also in the cycle variant, which is too slow to run before every merge.)
    r = cx('wait', a, '--timeout', '5')
    check('wait on a stopped session: gone, exit 3', r.returncode == 3, f'{r.returncode} {r.stdout}{r.stderr}')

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
    # submit the first line alone, so a prompt of several lines is not typed at all. A tmux
    # before 3.5 cannot tell, and a real Claude always takes one, so there cx pastes.
    if tm('display-message', '-p', '-t', session(cid)['terminal']['session_id'],
          '#{bracket_paste_flag}').strip():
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

    # Decoys untouched to the end.
    check('the decoys are still running', session(decoy['id']) and session(decoy2['id']))
    for marker in ('MARK-1', 'MARK-2', 'MARK-3', 'MARK-4', 'MARK-6', 'MARK-7', 'MARK-8', 'MARK-9'):
        check(f'{marker} never typed anywhere', nowhere(marker))


def ready_to_cycle():
    """An idle Claude with a conversation, its pane logged."""
    handoff = tmp / 'handoff.md'
    handoff.write_text('# task\ndo the thing\n')
    cid = detach('claude', '--detach', '-n', 'cw', '--handoff', str(handoff))['id']
    check('the agent to cycle is ready', until(lambda: f'READING {handoff} and continue from it.' in screen(cid), 30)
          and until(lambda: (session(cid) or {}).get('activity') == 'idle'
                    and (session(cid) or {}).get('conversation')), str(session(cid)))
    pipe_all()
    return cid


def local_compact():
    cid = ready_to_cycle()
    compact_on_agents(cid)
    cx('kill', cid, '--yes')


def local_lost():
    cid = ready_to_cycle()
    self_clear(cid, lost_only=True)
    cx('kill', cid, '--yes')


def local_cycles():
    cid = ready_to_cycle()
    self_clear(cid)
    replace_after_draft(cid)
    replace_with_background()

    # Stop: kill forgets it; afterwards writes say it ended / is not owned.
    r = cx('kill', cid, '--yes')
    check('kill the captured id', r.returncode == 0, r.stderr)
    check('kill forgets it', all(o['id'] != cid for o in json.loads(REGISTRY.read_text())))
    r = cx('wait', cid, '--timeout', '5')
    check('wait on a gone session exits 3', r.returncode == 3, str(r.returncode))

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


def compact_on_agents(cid, D=()):
    """`cx compact ID` while the agent's turn is over and it waits on background subagents
    (its record says busy): typed, and done once its log shows the compact ended and the
    box is back, not when the subagents end; `cx wait` still says it is at work. A draft
    in the box is waited out, never typed over; a turn at work is refused. The fake writes
    Claude's log meanwhile (`cx read` shows it instead of the screen), only here."""
    flag = home / 'fake-log'
    had = flag.exists()
    flag.touch()
    try:
        compact_cases(cid, D)
    finally:
        if not had:
            flag.unlink()


def compact_cases(cid, D):
    shown = lambda: cx('read', cid, '--screen', *D).stdout
    dev = ['--device', 'fixture'] if D else []
    me = lambda: next((x for x in json.loads(cx('sessions', *dev).stdout) if x['id'] == cid), {})
    activity = lambda: me().get('activity')
    cx('wait', cid, '--timeout', '20', *D)
    # At work (a turn, not only subagents): refused, nothing typed.
    cx('send', cid, 'run: sleep 15', *D)
    check('compact: a turn at work', until(lambda: activity() == 'running', 10), str(me()))
    pipe_all()
    r = cx('compact', cid, 'MARK-CB1', *D)
    check('compact of a turn at work is refused', r.returncode != 0 and 'needs it idle' in r.stderr,
          r.stdout + r.stderr)
    check('and nothing typed', nowhere('MARK-CB1'))
    cx('wait', cid, '--timeout', '20', *D)

    cx('send', cid, 'bgwait 40', *D)
    check('compact: waiting on a subagent', until(
        lambda: activity() == 'running' and 'Waiting for 1 background agent' in shown(), 15), shown())
    t0 = time.monotonic()
    r = cx('compact', cid, 'keep', 'the', 'agents', *D, timeout=120)
    took = time.monotonic() - t0
    res = json.loads(r.stdout) if r.returncode == 0 and r.stdout.startswith('{') else {}
    check('compact goes through while subagents run', r.returncode == 0
          and 'Compacted:  keep the agents' in shown(), r.stdout + r.stderr + shown())
    check('and is done without waiting for them', res.get('state') == 'background'
          and res.get('activity') == 'running' and took < 25 and activity() == 'running',
          f'{took:.1f}s {r.stdout}')
    w = cx('wait', cid, '--timeout', '2', *D)
    check('cx wait still says it is at work', w.returncode == 2, w.stdout + w.stderr)
    until(lambda: activity() == 'idle', 60)

    # `cx resume` (the review board's bridge): busy only with a subagent, its turn over, it
    # takes a prompt; a turn at work does not.
    cx('send', cid, 'bgwait 60', *D)
    check('resume: waiting on a subagent', until(
        lambda: activity() == 'running' and 'Waiting for 1 background agent' in shown(), 15), shown())
    r = cx('resume', cid, '--check')
    check('resume --check: ready while only a subagent runs', r.returncode == 0
          and '"ready":true' in r.stdout, r.stdout + r.stderr)
    r = cx('resume', cid, 'MARK-RESUME-BG', timeout=120)
    check('resume goes in while only a subagent runs', r.returncode == 0
          and 'MARK-RESUME-BG' in shown(), r.stdout + r.stderr + shown())
    until(lambda: activity() == 'idle', 90)
    # Its turn over, a subagent running, and no `Waiting for ...` row to say so.
    cx('send', cid, 'bgnote 40', *D)
    check('resume: a subagent runs, no spinner row', until(
        lambda: activity() == 'running' and 'NOTED' in shown() and '3 agents' in shown(), 15)
        and 'Waiting for' not in shown()[shown().rindex('NOTED'):], shown())
    r = cx('resume', cid, '--check')
    check('resume --check: ready without the spinner row', r.returncode == 0
          and '"ready":true' in r.stdout, r.stdout + r.stderr)
    r = cx('resume', cid, 'MARK-RESUME-NOROW', timeout=120)
    check('resume goes in without the spinner row', r.returncode == 0
          and 'MARK-RESUME-NOROW' in shown(), r.stdout + r.stderr + shown())
    until(lambda: activity() == 'idle', 90)
    cx('send', cid, 'run: sleep 15', *D)
    until(lambda: activity() == 'running', 10)
    pipe_all()
    r = cx('resume', cid, '--check')
    check('resume --check: a turn at work is not ready', r.returncode == 1
          and '"ready":false' in r.stdout and 'busy' in r.stdout, r.stdout + r.stderr)
    r = cx('resume', cid, 'MARK-RESUME-WORK')
    check('nor typed into', r.returncode == 1 and nowhere('MARK-RESUME-WORK'), r.stdout + r.stderr)
    cx('wait', cid, '--timeout', '30', *D)

    # A draft typed while it waits on subagents: waited out, then compacted.
    cx('send', cid, 'bgwait 40', *D)
    until(lambda: 'Waiting for 1 background agent' in shown(), 15)
    target = me()['terminal']['session_id']
    tm('send-keys', '-t', target, '-l', 'my compact draft')
    p = subprocess.Popen([str(CX), 'compact', cid, 'AFTER-DRAFT', *D], env=env, cwd=proj,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    time.sleep(6)
    check('a draft during the background wait: nothing typed over it', p.poll() is None
          and 'AFTER-DRAFT' not in shown() and 'my compact draft' in shown(), shown())
    tm('send-keys', '-t', target, 'C-u')
    out, err = p.communicate(timeout=120)
    check('then the compact goes in', p.returncode == 0 and 'Compacted:  AFTER-DRAFT' in shown()
          and '"state":"background"' in out and 'my compact draft' not in shown().split('Compacted:')[-1],
          out + err + shown())
    until(lambda: activity() == 'idle', 60)

    # A compact that did not compact ends at once, said so (exit 1), on both paths: an Esc
    # while it compacts logs nothing; nothing to compact logs no summary.
    def ended(name, focus, state, bg):
        if bg:
            cx('send', cid, 'bgwait 60', *D)
            until(lambda: 'Waiting for 1 background agent' in shown(), 15)
        else:
            until(lambda: activity() == 'idle', 60)
        t0 = time.monotonic()
        r = cx('compact', cid, focus, '--timeout', '60', *D, timeout=120)
        took = time.monotonic() - t0
        res = json.loads(r.stdout) if r.stdout.startswith('{') else {}
        check(f'{name}: ends promptly as {state}', r.returncode == 1 and res.get('state') == state
              and took < 25, f'{took:.1f}s {r.stdout} {r.stderr}')
    ended('an interrupted compact while subagents run', 'ESC-1', 'interrupted', True)
    ended('a compact with nothing to compact while subagents run', 'EMPTY-1', 'failed', True)
    until(lambda: activity() == 'idle', 70)
    ended('an interrupted compact of an idle agent', 'ESC-2', 'interrupted', False)
    ended('a compact of an idle agent with nothing to compact', 'EMPTY-2', 'failed', False)

    # A compact done, then a report's long turn right after it: done at once (with
    # subagents running), or, on an idle agent, after a short settle (`compacted`), never
    # waiting out the turn or ending in a timeout.
    cx('send', cid, 'bgwait 60', *D)
    until(lambda: 'Waiting for 1 background agent' in shown(), 15)
    t0 = time.monotonic()
    r = cx('compact', cid, 'REPORT-1', *D, timeout=120)
    took = time.monotonic() - t0
    res = json.loads(r.stdout) if r.stdout.startswith('{') else {}
    check('a compact with a report turn right after: done at once', r.returncode == 0
          and res.get('state') == 'background' and took < 12, f'{took:.1f}s {r.stdout} {r.stderr}')
    until(lambda: activity() == 'idle', 80)
    t0 = time.monotonic()
    r = cx('compact', cid, 'REPORT-2', *D, timeout=120)
    took = time.monotonic() - t0
    res = json.loads(r.stdout) if r.stdout.startswith('{') else {}
    check('an idle agent\'s compact with a long turn after: done promptly, not after it', r.returncode == 0
          and res.get('state') == 'compacted' and took < 12, f'{took:.1f}s {r.stdout} {r.stderr}')
    cx('wait', cid, '--timeout', '40', *D)

    # A person submits their draft while cx waits for it to clear: their turn runs (its
    # box showing, as Claude's does), so nothing is typed into it.
    cx('send', cid, 'bgwait 60', *D)
    until(lambda: 'Waiting for 1 background agent' in shown(), 15)
    target = me()['terminal']['session_id']
    tm('send-keys', '-t', target, '-l', 'run: sleep 10')
    pipe_all()
    p = subprocess.Popen([str(CX), 'compact', cid, 'MARK-CB2', *D], env=env, cwd=proj,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    time.sleep(4)
    tm('send-keys', '-t', target, 'Enter')
    out, err = p.communicate(timeout=120)
    check('a draft submitted while the compact waits: refused, nothing typed into its turn',
          p.returncode != 0 and 'a turn started' in err and nowhere('MARK-CB2'), out + err)
    until(lambda: activity() == 'idle', 70)


def replace_keeps_claude_name():
    """A Claude the user named in Claude itself (`/rename`, no -n) hands off with
    `--replace` and no -n: its successor takes that name (Claude's own `--name` too), so
    peers' messages to the name reach it. Before 0.8.26 it got Claude's AI title. A name a
    hook gave it goes the same way. Until then `cx send` takes the name it has, or had."""
    # Its screen, not Claude's log (the self-clear cases turned the fake's log on).
    screen = lambda sid: cx('read', sid, '--screen').stdout
    a = detach('claude', '--detach', str(proj))['id']
    check('the unnamed claude is idle', until(lambda: session(a) and session(a).get('activity') == 'idle', 30))
    r = cx('send', a, '/rename Coordinator Alpha')
    check('renamed in Claude', r.returncode == 0 and until(lambda: 'renamed to Coordinator' in screen(a)), r.stderr)
    r = cx('send', a, '/hookname drone-wiring')
    check('and by a hook', r.returncode == 0 and until(
        lambda: (session(a) or {}).get('name') == 'drone-wiring', 20), r.stderr + str(session(a)))
    for name, word in (('drone-wiring', 'NOW-NAMED'), ('Coordinator Alpha', 'ONCE-NAMED')):
        r = cx('send', name, word)
        check(f'cx send reaches it by the name it {"has" if "NOW" in word else "had"}', r.returncode == 0
              and until(lambda: word in screen(a)), r.stderr)
    r = cx('send', 'Coordinator Alpha', 'MARK-9', extra={'TMUX': f'{SOCKET},1,9', 'TMUX_PANE': '%99'})
    check('from a terminal that did not start it, the refusal says what it is called now', r.returncode != 0
          and 'now called "drone-wiring"' in r.stderr and a in r.stderr and 'owner-only' in r.stderr
          and 'MARK-9' not in screen(a), r.stderr)
    r = cx('send', 'nobody-ever', 'MARK-10')
    check('a name nobody had is refused as before', r.returncode != 0
          and 'was not started with --detach here' in r.stderr, r.stderr)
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
    check('the successor has the name the hook gave', b and until(
        lambda: (session(b) or {}).get('name') == 'drone-wiring', 20),
        str(b and session(b)))
    argv = (home / 'claude-argv').read_text().splitlines()
    check("and Claude's own name (--name)", '--name' in argv
          and argv[argv.index('--name') + 1] == 'drone-wiring', str(argv))
    # Its Claude records `--name` as a person's, so cx's record says whose it is, and the
    # name follows Claude's from here on, as before the hand-off.
    rec = json.loads((home / f'.local/state/cx/{b}.json').read_text()) if b else {}
    check("cx's record says a hook gave it, and in which session", rec.get('name_from') == {
        'session': a, 'name': 'drone-wiring', 'hook': True}, str(rec))
    tm('send-keys', '-t', f'={b}:', '/hookname drone-build', 'Enter')
    check('the hook can still rename the successor', until(
        lambda: (session(b) or {}).get('name') == 'drone-build', 20), str(session(b)))
    now = session(b)
    r = helper('rename_session', dict({k: now[k] for k in ('id', 'pid', 'started', 'boot_id')}, name='Mine'))
    rec = json.loads((home / f'.local/state/cx/{b}.json').read_text())
    check("a rename in cx is a person's, whatever came before", r['error'] is None and rec.get('named') is True
          and 'name_from' not in rec and session(b).get('name') == 'Mine', str(r) + str(rec))
    for sid in (b, a):
        if sid:
            cx('kill', sid, '--yes')


def self_clear(cid, lost_only=False):
    """`cx clear --self`: the agent asks as its last action; a detached waiter clears it
    only at the safe point (turn over, its log quiet, no draft, no question, no /btw); what
    is said after the request delays it until that turn is over and is carried over (as
    text in a private file beside the pane's history, which the prompt names); it saves the
    pane's history first and submits the handoff prompt once. The fake writes Claude's log
    from here on (the waiter reads it)."""
    (home / 'fake-log').touch()
    STATE = home / '.local/state/cx/self-clear.json'
    CHAIN = home / '.local/state/cx/clear-chain.json'
    out = home / 'selfclear.out'
    target = lambda: session(cid)['terminal']['session_id']
    log = lambda: ''.join(p.read_text(errors='replace') for p in logs.glob('*.log'))
    count = lambda m: log().count(m)
    record = lambda: json.loads(STATE.read_text()).get(cid, {}) if STATE.exists() else {}
    activity = lambda: (session(cid) or {}).get('activity')
    events = lambda: ' | '.join(e[1] for e in record().get('events', []))
    shown = lambda: cx('read', cid, '--screen').stdout
    h = tmp / 'self.md'
    h.write_text('# handoff\ncarry on\n')
    clears = lambda: count('❯ /clear')
    reads = lambda: count(f'READING {h} and continue')
    # The file on what came in after the request, beside the pane's history.
    came = lambda: pathlib.Path(record().get('history', '/x')).with_suffix('.after.md')
    section = lambda: came().read_text() if came().exists() else ''
    typed = lambda: log().split('❯ /clear')[-1]

    r = cx('clear', '--self', '--handoff', str(h))
    check('--self outside a cx session is refused', r.returncode != 0 and '$TMUX' in r.stderr, r.stderr)
    empty = tmp / 'self-empty.md'
    empty.write_text('')
    cx('send', cid, f'selfclear {empty}')
    check('--self with an empty handoff is refused, nothing waits', until(
        lambda: out.exists() and 'missing or empty' in out.read_text(), 20) and not record(),
        out.read_text() if out.exists() else 'no output')
    cx('wait', cid, '--timeout', '20')

    def run(mode='', secs='', hold=''):
        """The agent runs `cx clear --self` mid-turn; its printed JSON. `secs` bounds the
        wait for a safe point, `hold` the wait on past it while a dialog is open."""
        out.unlink(missing_ok=True)
        cx('send', cid, f'selfclear {h} {mode} {secs} {hold}'.rstrip())
        until(lambda: out.exists() and 'TOOK-MS' in out.read_text(), 30)
        text = out.read_text() if out.exists() else ''
        res = next((json.loads(l) for l in text.splitlines() if l.startswith('{')), {})
        took = next((int(l.split()[1]) for l in text.splitlines() if l.startswith('TOOK-MS')), 10 ** 6)
        # It returned while the turn was running, well before anything was typed.
        res['returned_mid_turn'] = took < 5000
        return res, text

    # Its log cannot be read when it asks (here two logs name its conversation; on a loaded
    # machine a read just fails now and then, seen live 12-23): read again for a while, and
    # when it stays so, refused with the reason.
    twin = home / f".claude/projects/-twin/{session(cid)['conversation']}.jsonl"
    twin.parent.mkdir(parents=True, exist_ok=True)
    twin.write_text('{}\n')
    res, text = run()
    check('a log it cannot read: refused with the reason, nothing waits',
          'more than one log names this conversation' in text and 'nothing started' in text
          and not res.get('pending') and not record(), text)
    cx('wait', cid, '--timeout', '20')
    gone = threading.Timer(4, twin.unlink)
    gone.start()
    res, text = run('cancel')
    gone.join()
    check('a log it can read a moment later: taken', res.get('pending') is True, text)
    check('and withdrawn again', until(lambda: record().get('state') not in (None, 'waiting'), 10),
          json.dumps(record()))
    cx('wait', cid, '--timeout', '20')

    def cleared(name, base, read, res, before):
        check(f'{name}: cleared once it was safe', until(lambda: record().get('state') == 'cleared', 60),
              json.dumps(record()))
        time.sleep(2)
        check(f'{name}: /clear typed once', clears() == base + 1, f'{clears()} vs {base}')
        check(f'{name}: the handoff prompt submitted once', reads() == read + 1, str(reads()))
        check(f'{name}: it names the old transcript',
              f"previous conversation is {home}/.claude/projects/-proj/{before}.jsonl: search it"
              in typed() and "don't read it through." in typed(), typed()[-900:])
        hist = pathlib.Path(res.get('history', '/nonexistent'))
        check(f'{name}: the history file was written first', hist.exists() and '\x1b' not in hist.read_text()
              and 'TURN-OVER' in hist.read_text(), str(hist))
        chain = json.loads(CHAIN.read_text()).get(cid, []) if CHAIN.exists() else []
        last = chain[-1] if chain else {}
        check(f'{name}: the chain records old and new conversations with the history',
              last.get('from') == before and last.get('to') not in (None, before)
              and last.get('history') == str(hist)
              and (last.get('transcript') or '').endswith(f"{before}.jsonl"), json.dumps(chain))
        # cx's identity follows the new conversation (the agent's own record of it).
        recs = [json.loads(p.read_text()) for p in (home / '.claude/sessions').glob('*.json')]
        check(f'{name}: the session now reports the new conversation',
              until(lambda: (session(cid) or {}).get('conversation') == last.get('to'), 10)
              and any(r.get('sessionId') == last.get('to') for r in recs), str(session(cid)))
        cx('wait', cid, '--timeout', '20')

    def carried(name, base, read, res, before, after=None, holds=()):
        """Cleared after what came, whose kind is in the record and whose words (`holds`) are
        in the private file the prompt names; none of it is in the handoff."""
        cleared(name, base, read, res, before)
        check(f'{name}: carried over in the record', 'carried over' in events(), events())
        check(f'{name}: the prompt has it read the file on what came',
              f'Then read {came()} the same way: it is what came in after' in typed(), typed()[-900:])
        check(f'{name}: the file holds it, private, and the handoff none of it',
              all(w in section() for w in holds or ('\n### ',))
              and (came().stat().st_mode & 0o777, came().parent.stat().st_mode & 0o777) == (0o600, 0o700)
              and h.read_text() == '# handoff\ncarry on\n', section() + h.read_text())
        if after:
            check(f'{name}: the clear came after it', log().rfind('❯ /clear') > log().rfind(after),
                  log()[-600:])

    def gave_up(name, says, base, read, res):
        check(f'{name}: gave up', until(lambda: record().get('state') in ('gave-up', 'failed'), 40)
              and says in (record().get('why') or ''), json.dumps(record()))
        time.sleep(2)
        check(f'{name}: typed nothing, saved no history', clears() == base and reads() == read
              and not pathlib.Path(res.get('history', '/x')).exists(), f'{clears()} vs {base}')
        cx('wait', cid, '--timeout', '20')

    def now():
        return clears(), reads(), session(cid)['conversation']

    def clear_lost():
        """`/clear` lost: taken into a person's message (seen live 12-23, the request then
        failed ten minutes later), or dropped with nothing logged. The waiter waits again
        and clears."""
        tries = lambda: events().count('typing /clear')
        base, read, before = now()
        (home / 'swallow-clear').touch()
        res, text = run()
        check('a swallowed /clear: it went into their message', until(
            lambda: 'GOT: light well/clear' in log(), 60), log()[-300:])
        # Its echo, `/clear` alone, is in the log for each try.
        carried('a swallowed /clear', base + 1, read, res, before, 'GOT: light well/clear',
                ['The user\n\n> light well/clear\n'])
        check('a swallowed /clear: said so, typed twice', 'took /clear with it' in events()
              and tries() == 2, events())
        (home / 'swallowed').unlink()

        # The same with their next words already in the box: a draft, waited out.
        base, read, before = now()
        met = count('GOT: light well/clear')
        (home / 'swallow-clear').touch()
        (home / 'draft-after').touch()
        res, text = run()
        check('typing met /clear: their next words are in the box', until(
            lambda: count('GOT: light well/clear') == met + 1 and 'and one more' in shown(), 60), shown())
        until(lambda: 'draft' in events(), 60)
        time.sleep(3)
        check('typing met /clear: waiting, their draft untouched', record().get('state') == 'waiting'
              and 'draft' in events() and 'and one more' in shown() and clears() == base + 1,
              json.dumps(record()))
        tm('send-keys', '-t', target(), 'C-u')
        carried('typing met /clear', base + 1, read, res, before, 'GOT: light well/clear')

        base, read, before = now()
        (home / 'drop-clear').touch()
        res, text = run()
        check('a dropped /clear: waits again', until(lambda: '/clear did nothing' in events(), 90), events())
        # What came in while /clear was on its way: nothing before it, so no file till then.
        (home / 'at-clear').touch()
        cleared('a dropped /clear', base + 1, read, res, before)
        check('what came in while /clear was on its way is in the file, and the prompt names it',
              '> and in time for noon\n' in section() and f'Then read {came()} the same way' in typed()
              and 'more was logged before /clear' in events(), section() + typed()[-900:] + events())

        # (Last: it ends the session.) No new conversation at all: what came is still kept.
        (home / 'at-clear').touch()
        (home / 'end-at-clear').touch()
        run()
        check('the session ended after /clear: said so', until(
            lambda: 'ended after /clear' in (record().get('why') or ''), 90), json.dumps(record()))
        check('the session ended after /clear: what came last is in the file',
              '> and in time for noon\n' in section(), section() + events())

    cx('send', cid, 'before HIST-MARK')
    cx('wait', cid, '--timeout', '20')

    if lost_only:
        return clear_lost()

    # 1. The turn goes on after the call; a draft left after it is waited out, never typed
    # over; once the person deletes it, the clear goes ahead.
    base, read, before = now()
    res, text = run('twice')
    check('--self returns at once with the pending JSON', res.get('pending') is True
          and res.get('id') == cid and res.get('history', '').endswith('.txt') and res['returned_mid_turn'],
          text)
    check('a second --self while one waits is refused', 'already waiting' in text, text)
    check('nothing typed while its turn runs', until(lambda: 'TURN-OVER' in shown(), 15)
          and clears() == base, shown())
    until(lambda: activity() == 'idle', 10)
    tm('send-keys', '-t', target(), '-l', 'my draft')
    time.sleep(6)
    check('a draft left after the turn: nothing typed, it waits', clears() == base
          and record().get('state') == 'waiting' and 'draft' in events(), events())
    s = cx('clear', cid, '--status')
    check('--status shows it waiting and why', json.loads(s.stdout or '{}').get('state') == 'waiting'
          and 'draft' in s.stdout, s.stdout + s.stderr)
    tm('send-keys', '-t', target(), 'C-u')
    cleared('after a deleted draft', base, read, res, before)
    check('the clear came after the turn', log().rfind('❯ /clear') > log().rfind('TURN-OVER'))
    check('nothing came: no file, and the prompt says no more',
          h.read_text() == '# handoff\ncarry on\n' and not came().exists()
          and 'the same way' not in typed()
          and 'running at the clear' not in typed(), h.read_text() + typed()[-900:])
    check('the history keeps what was on screen before the clear',
          'HIST-MARK' in pathlib.Path(res['history']).read_text())

    # 2. A person writes to it after the request: the reply may ask them something, so the
    # clear waits until nobody has written for a while after that turn (30 s; 15 s here),
    # then goes ahead. What they wrote is in the private file, a password too, and nowhere else;
    # what `cx send` typed is there under another heading than theirs.
    base, read, before = now()
    res, text = run()
    until(lambda: activity() == 'idle', 15)
    tm('send-keys', '-t', target(), '-l', 'wait, also check X')
    tm('send-keys', '-t', target(), 'Enter')
    check('the person\'s prompt is taken', until(lambda: 'GOT: wait, also check X' in log(), 10))
    until(lambda: activity() == 'idle', 15)
    tm('send-keys', '-t', target(), '-l', 'the box password is sunflower')
    tm('send-keys', '-t', target(), 'Enter')
    check('and one with a password', until(lambda: 'GOT: the box password' in log(), 10))
    time.sleep(10)
    check('a person wrote: not cleared soon after the reply', clears() == base
          and record().get('state') == 'waiting' and 'a person wrote' in events(), events())
    until(lambda: activity() == 'idle', 15)
    r = cx('send', cid, 'sent by another session')
    check('and one through cx send', r.returncode == 0 and until(
        lambda: 'GOT: sent by another' in log(), 10), r.stdout + r.stderr)
    carried('a prompt after the request', base, read, res, before, 'GOT: wait, also check X',
            [' The user\n\n> wait, also check X\n', ' The user\n\n> the box password is sunflower\n',
             ' Sent through cx\n\n> sent by another session\n', 'never copy a password or key'])
    kept = [str(f.relative_to(home)) for f in (home / '.local/state/cx').rglob('*')
            if f.is_file() and b'sunflower' in f.read_bytes()]
    check('the password is only beside the pane\'s history',
          kept and all('/pane-history/' in f for f in kept), str(kept))
    st = cx('clear', cid, '--status').stdout
    check('--status names the file and tells kinds, no words', '.after.md' in st and 'a prompt' in st
          and not any(w in st for w in ('sunflower', 'also check', 'sent by')), st)

    # 3. A question open after its turn: it waits; once the person answers, that turn
    # ends and it clears, carrying the answer over.
    base, read, before = now()
    res, text = run('ask')
    check('the question shows', until(lambda: activity() == 'waiting', 15), str(session(cid)))
    time.sleep(6)
    check('a question: nothing typed, it waits', clears() == base and 'ANSWER' not in log()
          and record().get('state') == 'waiting' and 'question' in events(), events())
    tm('send-keys', '-t', target(), '-l', 'blue')
    tm('send-keys', '-t', target(), 'Enter')
    check('the person answers it', until(lambda: 'ANSWER: blue' in log(), 10), log()[-300:])
    carried('an answer after the request', base, read, res, before, 'ANSWER: blue',
            [' The user answered\n\nAsked: Pick a color\n\n> blue\n'])
    # 4. A /btw side chat open over an idle prompt: it waits; closed, the clear goes ahead.
    base, read, before = now()
    res, text = run('btw')
    check('the side chat shows', until(lambda: 'esc to close' in shown(), 15), shown())
    # (Its log ends in a tool result here: the turn counts as over after the grace.)
    until(lambda: 'side chat' in events(), 20)
    time.sleep(3)
    check('a /btw side chat: nothing typed, it waits', clears() == base and 'BTW-GOT' not in log()
          and record().get('state') == 'waiting' and 'side chat' in events(), events())
    tm('send-keys', '-t', target(), 'Escape')
    check('the person closes it', until(lambda: 'BTW-CLOSED' in log(), 10), log()[-300:])
    cleared('after a side chat', base, read, res, before)

    # 5. Cancelled in the same turn: nothing typed, and the status says so.
    base, read, before = now()
    res, text = run('cancel')
    said = lambda: out.read_text().replace(' ', '') if out.exists() else ''
    check('--cancel withdraws it', until(lambda: '"state":"cancelled"' in said(), 15)
          and '"cancelled":true' in said(), said())
    time.sleep(10)
    check('cancelled: typed nothing', clears() == base and reads() == read
          and record().get('state') == 'cancelled', json.dumps(record()))
    cx('wait', cid, '--timeout', '20')

    # 6. Another conversation in the pane while it waits (/resume): never typed into.
    base, read, before = now()
    res, text = run('resume')
    gave_up('another conversation', 'conversation changed', base, read, res)

    # 8. A person's prompt sent after the waiter's last look but before its first key
    # (while it waits on someone typing): seen right before the key, nothing typed then;
    # it clears once that turn is over, carrying the prompt over.
    base, read, before = now()
    res, text = run('late')
    check('the late prompt is taken while it waits', until(
        lambda: 'LATE-PROMPT' in (home / f'.claude/projects/-proj/{before}.jsonl').read_text(), 40))
    check('not typed while that turn ran', until(lambda: 'late done' in pathlib.Path(
        home / f'.claude/projects/-proj/{before}.jsonl').read_text(), 20) and clears() == base,
        f'{clears()} vs {base}')
    carried('a prompt just before the first key', base, read, res, before,
            holds=['> LATE-PROMPT from the person\n'])
    check('the record tells its kind, not its words', 'a prompt' in events()
          and 'LATE-PROMPT' not in STATE.read_text() + CHAIN.read_text(), events())

    # 9. A background task's or subagent's report after the request: the old conversation
    # took it in; it clears after that turn, and the new one finds it in the file.
    base, read, before = now()
    res, text = run('report')
    carried('a report after the request', base, read, res, before,
            holds=['Report: W1 finished', "last words after that:\n\n> W1 noted"])
    check('the report is in the record, by its kind', "subagent's report" in events()
          and 'W1' not in events(), events())

    # 9b. Reports keep coming every few seconds (a busy orchestrator): it still clears,
    # once its log is quiet for a moment, within its bound, after the last one.
    base, read, before = now()
    res, text = run('chatty', '90')
    old_log = home / f'.claude/projects/-proj/{before}.jsonl'
    check('reports keep coming: not cleared meanwhile', until(
        lambda: 'W3 noted' in old_log.read_text(), 30) and clears() == base, f'{clears()} vs {base}')
    carried('reports every few seconds', base, read, res, before,
            holds=[f'Report: W{i} finished' for i in range(1, 7)])

    # 10. A cancel once /clear is being typed: too late, said so; the clear goes through.
    base, read, before = now()
    res, text = run('latecancel')
    lc = home / 'latecancel.out'
    cleared('a late cancel', base, read, res, before)
    check('a late --cancel says it is too late', until(lambda: lc.exists() and 'RC ' in lc.read_text(), 20)
          and 'too late' in lc.read_text() and 'RC 0' not in lc.read_text(),
          lc.read_text() if lc.exists() else 'no output')
    check('and the record says cleared', record().get('state') == 'cleared', json.dumps(record()))
    check('the late cancel is recorded, not thrown away', record().get('cancel_asked') is True
          and 'cancel asked' in events(), json.dumps(record()))

    # 7. A question dialog open past its bound: it waits on for the dialog (a subagent's
    # permission prompt held a session overnight, and a give-up there left it never
    # cycling, 12-21); answered, it clears.
    base, read, before = now()
    res, text = run('ask', '8', '120')
    time.sleep(14)
    check('a dialog open past the bound: still waiting, typing nothing',
          record().get('state') == 'waiting' and 'waiting on until it is answered' in events()
          and clears() == base, json.dumps(record()))
    tm('send-keys', '-t', target(), '-l', 'red')
    tm('send-keys', '-t', target(), 'Enter')
    cleared('a dialog answered past the bound', base, read, res, before)

    # 7b. Not answered within the hold either: it gives up having typed nothing.
    base, read, before = now()
    res, text = run('ask', '8', '14')
    check('given up after its bound', until(lambda: record().get('state') == 'gave-up', 40)
          and 'no safe point' in (record().get('why') or ''), json.dumps(record()))
    check('having typed nothing and saved no history', clears() == base and 'ANSWER' not in
          log().split('TURN-OVER')[-1] and not pathlib.Path(res.get('history', '/x')).exists())
    tm('send-keys', '-t', target(), '-l', 'red')
    tm('send-keys', '-t', target(), 'Enter')
    cx('wait', cid, '--timeout', '20')
    time.sleep(2)
    check('nor anything after', clears() == base and reads() == read)

    # 11. Its turn over while a background subagent runs: Claude's record still says busy
    # (and cx still reports it running), the spinner row is over its box; it clears, and
    # the subagent's work goes on. Claude's update notice shows between that row and the box.
    base, read, before = now()
    (home / 'update-notice').touch()
    res, text = run('bg')
    check('the update notice shows over the box', until(
        lambda: 'Restart to update' in shown().split('Waiting for 1 background agent')[-1], 15), shown())
    check('waiting on a subagent: shown running', until(
        lambda: activity() == 'running' and 'Waiting for 1 background agent' in shown(), 15),
        shown())
    w = cx('wait', cid, '--timeout', '2')
    check('cx wait still says it is not done', w.returncode == 2, w.stdout + w.stderr)
    # Cleared while the subagent runs, not once it ended and the session went idle.
    at_work = lambda: any(p.suffix != '.gen' for p in home.glob('bg-on-*'))
    check('a turn waiting on a subagent: cleared before the subagent ended', until(
        lambda: record().get('state') == 'cleared', 60) and at_work(), json.dumps(record()))
    cleared('a turn waiting on a subagent', base, read, res, before)
    check('and the prompt says it still runs', 'The helper running at the clear still runs and '
          "reports to you; finished ones can't be messaged." in typed(), typed()[-900:])
    (home / 'update-notice').unlink()
    until(lambda: not at_work(), 60)
    cx('wait', cid, '--timeout', '20')

    # 11b. The same with no `Waiting for ...` row at all (Claude Code 2.1.355, seen live
    # 12-23: every self-clear there gave up after 30 minutes): cleared all the same.
    base, read, before = now()
    # A report that starts no turn is the last thing in its log (seen live 12-23 too).
    (home / 'no-wait-row').touch()
    res, text = run('bgagain')
    check('no waiting row: shown running', until(
        lambda: activity() == 'running' and '3 agents' in shown().split('TURN-OVER')[-1], 15)
        and 'Waiting for' not in shown().split('TURN-OVER')[-1], shown())
    check('no waiting row: cleared before the subagent ended', until(
        lambda: record().get('state') == 'cleared', 60) and at_work(), json.dumps(record()))
    cleared('no waiting row', base, read, res, before)
    (home / 'no-wait-row').unlink()
    until(lambda: not at_work(), 60)
    cx('wait', cid, '--timeout', '20')

    # 12. A draft typed while it waits on subagents: waited out, never typed over.
    base, read, before = now()
    res, text = run('bgdraft')
    check('two subagents: spinner row', until(lambda: 'Waiting for 2 background agents' in shown(), 15),
          shown())
    tm('send-keys', '-t', target(), '-l', 'my bg draft')
    time.sleep(10)
    check('a draft during the background wait: nothing typed, it waits', clears() == base
          and record().get('state') == 'waiting' and 'draft' in events(), events())
    tm('send-keys', '-t', target(), 'C-u')
    cleared('after a draft in the background wait', base, read, res, before)
    # (The fake lists one row for its two: the prompt gives no number then.)
    check('subagents the screen counts two ways: no number', 'Helpers running at the clear still '
          'run and report to you' in typed(), typed()[-900:])

    # 12b. A subagent's report starts a turn in the new conversation right after /clear,
    # before the handoff prompt goes in: that turn is waited out, then the prompt is typed
    # once (the report is not someone taking over).
    base, read, before = now()
    res, text = run('clearreport')
    cleared('a report turn right after /clear', base, read, res, before)
    check('the handoff prompt came after the report\'s turn', log().rfind(f'READING {h}')
          > log().rfind('REPORT-W9-DONE') > log().rfind('REPORT-W9-START') > log().rfind('❯ /clear'),
          log()[-600:])
    new_log = home / f".claude/projects/-proj/{json.loads(CHAIN.read_text())[cid][-1]['to']}.jsonl"
    took = [json.loads(l)['message']['content'] for l in new_log.read_text().splitlines()]
    took = [c for c in took if isinstance(c, str) and not c.startswith('<command-name>')]
    check('the new conversation took the report, then the handoff prompt, once',
          len(took) == 2 and took[0].startswith('<task-notification>W9')
          and took[1].startswith(f'Read {h}'), json.dumps(took))

    # 13. The same row, but a call still waits for its result in its log: the turn is not
    # over, so it never clears (given up at its bound, typing nothing).
    base, read, before = now()
    res, text = run('bgpending', '12')
    check('a pending call: the spinner row shows', until(
        lambda: 'Waiting for 1 background agent' in shown(), 15), shown())
    gave_up('a pending call under the spinner row', 'no safe point', base, read, res)

    # 14. --prompt: the caller's own line is typed after the clear instead, once, as given
    # (a /goal stays a slash command); the handoff prompt is not typed.
    base, read, before = now()
    goal = '❯ /goal Continue from the handoff GOAL-MARK'
    goals = count(goal)
    res, text = run('goal')
    check('--prompt is in the request', res.get('prompt') == '/goal Continue from the handoff GOAL-MARK', text)
    check('--prompt: cleared', until(lambda: record().get('state') == 'cleared', 60), json.dumps(record()))
    time.sleep(2)
    check('--prompt: /clear once, the prompt once, as given, no handoff prompt',
          clears() == base + 1 and count(goal) == goals + 1 and reads() == read
          and 'GOAL-SET: Continue from the handoff GOAL-MARK' in log(), f'{clears()} {count(goal)} {reads()}')
    note = h.read_text()
    check('--prompt: the handoff names the old transcript, once, and no section when nothing came',
          note.count('<!-- cx self-clear') == 1 and not came().exists()
          and f'previous conversation is {home}/.claude/projects/-proj/{before}.jsonl' in note
          and note.startswith('# handoff\ncarry on\n'), note)
    chain = json.loads(CHAIN.read_text()).get(cid, [])
    check('--prompt: the chain records it and where the request was',
          chain and chain[-1].get('prompt', '').startswith('/goal') and chain[-1].get('after'), json.dumps(chain[-1:]))
    r = cx('clear', '--self', '--handoff', str(h), '--prompt', 'two\nlines')
    check('--prompt of several lines is refused', r.returncode != 0, r.stderr)
    cx('wait', cid, '--timeout', '20')

    # A handoff that lost its text (zero bytes, after a power cut): refused at once.
    zeros = tmp / 'zeros.md'
    zeros.write_bytes(b'\0' * 500)
    base, read, before = now()
    out.unlink(missing_ok=True)
    cx('send', cid, f'selfclear {zeros}')
    until(lambda: out.exists() and 'TOOK-MS' in out.read_text(), 30)
    check('a handoff of zero bytes is refused, nothing started', 'is missing or empty' in out.read_text()
          and record().get('handoff') != str(zeros) and clears() == base, out.read_text())
    cx('wait', cid, '--timeout', '20')

    # 14b. The handoff cannot be used (it was removed after the request): nothing is
    # cleared, and the record says why.
    gone = tmp / 'gone.md'
    gone.write_text('# handoff\n')
    base, read, before = now()
    out.unlink(missing_ok=True)
    cx('send', cid, f'selfclear {gone}')
    until(lambda: out.exists() and 'TOOK-MS' in out.read_text(), 30)
    gone.unlink()
    check('a handoff that is gone: not cleared, and why', until(
        lambda: record().get('state') == 'failed', 60) and 'cannot use the handoff' in (record().get('why') or ''),
        json.dumps(record()))
    time.sleep(2)
    check('and typed nothing', clears() == base and reads() == read, f'{clears()} vs {base}')
    cx('wait', cid, '--timeout', '20')

    # 15. `cx clear ID` (the shared safe point): a worker waiting on its subagents is
    # cleared and given the handoff.
    until(lambda: activity() == 'idle', 40)
    cx('send', cid, 'bgwait 30')
    check('bgwait: spinner row', until(lambda: 'Waiting for 1 background agent' in shown(), 15), shown())
    base, read, before = now()
    r = cx('clear', cid, '--handoff', str(h))
    check('cx clear of a worker waiting on subagents', r.returncode == 0 and '"cleared":true' in r.stdout
          and '"confirmed":true' in r.stdout, r.stdout + r.stderr)
    time.sleep(2)
    check('and it read the handoff once', clears() == base + 1 and reads() == read + 1,
          f'{clears()} {reads()}')
    until(lambda: activity() == 'idle', 40)


def replace_with_background():
    """--replace with a background shell running hands off at once and says so to both
    sides; the old session's `cx exit` is refused until the shell is gone."""
    out = {n: home / f'{n}.out' for n in ('replace', 'exit-bg', 'exit-agent', 'exit-hidden', 'exit-done')}
    for f in out.values():
        f.unlink(missing_ok=True)
    text = lambda n: out[n].read_text() if out[n].exists() else 'no output'
    done = lambda n, t: until(lambda: 'RC ' in text(n), t)
    h = tmp / 'bg-handoff.md'
    h.write_text('# handoff\nthe render lands in out/\n')
    old = detach('claude', '--detach', '-n', 'bgseat')['id']
    cx('send', old, f'replacebg {h}')
    check('--replace with a background shell hands off', done('replace', 90)
          and '"moved":true' in text('replace') and 'RC 0' in text('replace'), text('replace'))
    res = next((json.loads(l) for l in text('replace').splitlines() if l.startswith('{')), {})
    check('and its JSON names the shell', '1 shell, 1 monitor' in (res.get('background') or ''), str(res))
    new = res.get('id') or ''
    check('and the successor is told', new and until(
        lambda: 'stillrunsbackgroundwork' in ''.join(cx('read', new).stdout.split()), 20),  # wrapped mid-word
        cx('read', new).stdout if new else '')
    told = ''.join(cx('read', new).stdout.split()) if new else ''
    check('and where the old conversation is, with no word of helpers', 'Thepreviousconversationis'
          in told and '.jsonl:searchit' in told and 'runningattheclear' not in told, told)
    check('cx exit is refused while it runs', done('exit-bg', 30) and 'RC 1' in text('exit-bg')
          and 'background work that would end with it' in text('exit-bg') and session(old), text('exit-bg'))
    check('and while only a subagent runs, mid-turn', done('exit-agent', 30)
          and '1 subagent' in text('exit-agent') and 'RC 1' in text('exit-agent'), text('exit-agent'))
    check('and while a menu hides the screen', done('exit-hidden', 30)
          and 'cannot see whether' in text('exit-hidden') and session(old), text('exit-hidden'))
    (home / 'bg-done').touch()
    check('cx exit ends it once the shell is gone', until(lambda: not session(old), 30), text('exit-done'))
    check('and the successor runs on', bool(session(new)))
    if new:
        cx('kill', new, '--yes')
    out['replace'].unlink()
    (home / 'bg-force').touch()
    old = detach('claude', '--detach', '-n', 'bgforce')['id']
    cx('send', old, f'replacebg {h}')
    check('cx exit --force ends it with the shell on its screen', done('replace', 90)
          and until(lambda: not session(old), 30), text('replace') + text('exit-bg'))
    res = next((json.loads(l) for l in text('replace').splitlines() if l.startswith('{')), {})
    if res.get('id'):
        cx('kill', res['id'], '--yes')


def replace_after_draft(cid):
    """--replace with a draft in the box waits for it (bounded) instead of refusing at
    once; the draft cleared, it hands off. Last: it moves `cid`'s viewers away."""
    rep = home / 'replace.out'
    rep.unlink(missing_ok=True)
    cx('send', cid, 'replacedraft')
    check('--replace waits out a draft, then hands off', until(
        lambda: rep.exists() and 'RC ' in rep.read_text(), 120) and '"moved":true' in rep.read_text()
        and 'RC 0' in rep.read_text(), rep.read_text() if rep.exists() else 'no output')
    res = next((json.loads(l) for l in rep.read_text().splitlines() if l.startswith('{')), {}) \
        if rep.exists() else {}
    if res.get('id'):
        cx('kill', res['id'], '--yes')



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
    if newer:
        compact_on_agents(cid, D)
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
    elif CYCLE:
        local_cycles()
    elif LOST:
        local_lost()
    elif COMPACT:
        local_compact()
    else:
        local()
finally:
    if SOCKET.exists():
        tm('kill-server')
    shutil.rmtree(tmp, ignore_errors=True)

print(f'{len(failures)} failed' if failures else 'all passed')
sys.exit(1 if failures else 0)
