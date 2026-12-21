#!/usr/bin/env python3
"""`cx question ID` and `cx answer ID`, in tests/isolate.sh with a private HOME, state and
tmux dir. A fake Claude (bash copied as `claude`, as in tests/agent_resume.py) writes
Claude's native record and a transcript; on "ask NAME" it reports itself waiting and runs
a fake AskUserQuestion dialog drawn the way Claude Code 2.1.353 draws it (at the bottom of
the pane: tab bar with the open tab in reverse video, numbered rows, checkboxes, a
free-text row whose hint changes). Like the real one, the call reaches the transcript only
with its answer, or at once when something else is logged while it is open ("ask
NAME!logged"); Esc writes a rejection, and a closed dialog leaves the screen. Ctrl+C here
closes it with nothing written (a crash). Other "!" flags play the person at the device
at the moment cx types: "!close" presses Esc as cx's first key arrives, "!reject" as its
answering key arrives, "!blink" redraws the whole screen for a moment on cx's first
key, which is lost ("!longblink": for 2.5 s, longer than cx takes a blank for a close),
and "!unlog" answers without logging it and moves the transcript away for a few seconds
(a log cx cannot read). The fake logs every byte it reads, so each check sees exactly which keys arrived;
a refusal must leave that log untouched. "The person at the device" is tmux send-keys into
the pane (not an attached client, so it is not "someone typed").

  python tests/agent_question.py [path/to/cx]
"""
import json, os, pathlib, pty, shutil, signal, subprocess, sys, tempfile, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import isolation  # noqa: E402

isolation.isolate()
ROOT = pathlib.Path(__file__).resolve().parent.parent
CX = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / 'target/debug/cx').resolve()
tmp = pathlib.Path(tempfile.mkdtemp(prefix='cx-aq-', dir='/tmp'))  # short: sun_path
home, fake, proj = tmp / 'home', tmp / 'bin', tmp / 'home/proj'
for d in (home, fake, proj, tmp / 'tmux', tmp / 'agent'):
    d.mkdir(parents=True, exist_ok=True)
KEYS = tmp / 'keys.log'
ANSWERS = tmp / 'answers.jsonl'
TWO = [
    {'question': 'Pick a color', 'header': 'Color', 'multiSelect': False,
     'options': [{'label': c, 'description': c} for c in ('Red', 'Green', 'Blue')]},
    {'question': 'Pick toppings', 'header': 'Toppings', 'multiSelect': True,
     'options': [{'label': c, 'description': c} for c in ('Cheese', 'Ham', 'Olives')]},
]
TARGET = {'question': 'Which target?', 'header': 'Target', 'multiSelect': False,
          'options': [{'label': 'Staging', 'description': 'The shared cluster'},
                      {'label': 'Local', 'description': 'Your own machine'}]}
DIALOGS = {
    'two': TWO,
    'two-swap': TWO,  # becomes 'swapped' at its second key
    'swapped': [{'question': 'Delete the database?', 'header': 'Danger', 'multiSelect': False,
                 'options': [{'label': 'Yes', 'description': 'Drop it'},
                             {'label': 'No', 'description': 'Keep it'}]},
                {'question': 'Really?', 'header': 'Sure', 'multiSelect': False,
                 'options': [{'label': 'Yes', 'description': 'Yes'},
                             {'label': 'No', 'description': 'No'}]}],
    'one': [TARGET],
    # The same header and question, its options the other way round.
    'one-swapped': [dict(TARGET, options=TARGET['options'][::-1])],
    'pets': [{'question': 'Which pets?', 'header': 'Pets', 'multiSelect': True,
              'options': [{'label': c, 'description': 'A ' + c.lower()}
                          for c in ('Cat', 'Dog', 'Fish')]}],
    'extra': [TARGET],  # draws a numbered row after the free-text row
    # The same labels as 'one', another meaning (m7).
    'one-desc': [dict(TARGET, options=[{'label': 'Staging', 'description': 'The production cluster'},
                                       TARGET['options'][1]])],
}
(tmp / 'dialogs.json').write_text(json.dumps(DIALOGS))

TUI = r'''
import json, os, signal, subprocess, sys, termios, time, tty
name, keys_log, answers_log, transcript = sys.argv[1:5]
name, *flags = name.split('!')
dialogs = json.load(open(os.path.join(os.path.dirname(keys_log), 'dialogs.json')))
def load(which):
    global qs, n, st, active
    qs = dialogs[which]
    n = len(qs)
    st = [{'cursor': 0, 'checked': set(), 'typed': '', 'answer': None} for _ in qs]
    active = 0
load(name)
received = 0
TID = 'toolu_fake_%d' % ((sum(1 for _ in open(answers_log)) if os.path.exists(answers_log) else 0) + 1)
def call():
    return json.dumps({'type': 'assistant', 'message': {'content': [
        {'type': 'tool_use', 'id': TID, 'name': 'AskUserQuestion', 'input': {'questions': qs}}]}}) + '\n'
if 'logged' in flags:
    # Something else logged while the dialog is open (a queued message): 2.1.353 writes
    # the open call then, long before its result.
    with open(transcript, 'a') as f:
        f.write(call())
        f.write(json.dumps({'type': 'queue-operation', 'operation': 'enqueue', 'content': 'x'}) + '\n')
def rows(q):
    return len(q['options']) + 1
def draw(*_):
    out = ['─' * 60]
    if n == 1:
        out.append('  \x1b[1mAsk\x1b[0m\x1b[38;5;248m · \x1b[39m' + qs[0]['header'])
    else:
        bar = '  \x1b[1mAsk\x1b[0m'
        for i, label in enumerate([q['header'] + (' ✔' if st[i]['answer'] is not None else '')
                                   for i, q in enumerate(qs)] + ['Submit']):
            bar += ' ' + ('\x1b[1;7m %s \x1b[0m' % label if i == active else ' %s ' % label)
        out.append(bar)
    out.append('')
    hint = '  ↑/↓ to navigate · ←/→ to switch · enter to select · esc to cancel'
    if active == n:
        for q, s in zip(qs, st):
            out.append('  %s:  %s' % (q['header'], s['answer'] or 'Not answered'))
        out += ['', '  ❯ 1. Submit answers', '    2. Cancel']
    else:
        q, s = qs[active], st[active]
        multi = q['multiSelect']
        out.append('  ' + q['question'])
        labels = [o['label'] for o in q['options']] + [s['typed'] or 'Type something else']
        for i, label in enumerate(labels):
            pre = '  ❯ ' if s['cursor'] == i else '    '
            if multi:
                out.append(pre + '%d. [%s] %s' % (i + 1, '✔' if i in s['checked'] else ' ', label))
            else:
                mark = ' ✔' if s['answer'] == label else ''
                out.append(pre + '%d. %s%s' % (i + 1, label, mark))
            if i < len(q['options']):
                out.append(('           ' if multi else '       ') + q['options'][i]['description'])
        if name == 'extra':
            out.append('    %d. Chat about this' % (len(labels) + 1))
        if multi:
            out.append(('  ❯    ' if s['cursor'] == rows(q) else '       ') + ('Next' if n > 1 else 'Submit'))
        if not multi and s['cursor'] == rows(q) - 1:
            hint = '  enter to submit · ctrl+g to edit in VS Code · esc to cancel'  # as Claude shows it
    out += ['', hint]
    # Drawn at the bottom of the pane, as Claude's dialog is.
    height = os.get_terminal_size(1).lines
    out = [''] * max(0, height - len(out)) + out
    sys.stdout.write('\x1b[H\x1b[2J' + '\r\n'.join(out))
    sys.stdout.flush()
def log(entry):
    with open(answers_log, 'a') as f:
        f.write(json.dumps(entry) + '\n')
    return 'toolu_fake_%d' % sum(1 for _ in open(answers_log))
def finish(result, error=False):
    log(result)
    sys.stdout.write('\x1b[H\x1b[2J')  # the dialog leaves the screen
    sys.stdout.flush()
    with open(transcript, 'a') as f:
        if 'logged' not in flags:
            f.write(call())
        f.write(json.dumps({'type': 'user', 'message': {'content': [
            {'type': 'tool_result', 'tool_use_id': TID, 'is_error': error,
             'content': 'rejected' if error else 'The user answered'}]}}) + '\n')
    sys.exit(0)
def submit():
    if 'unlog' in flags:
        log({'_unlogged': name})
        subprocess.Popen(['sh', '-c', 'sleep 3; mv "$0" "$0.away"; sleep 6; mv "$0.away" "$0"',
                          transcript], start_new_session=True)
        sys.stdout.write('\x1b[H\x1b[2J')
        sys.stdout.flush()
        sys.exit(0)
    if 'reject' in flags:
        finish({'_rejected': name}, error=True)  # Esc at the device, with cx's last key
    finish({q['question']: st[i]['answer'] for i, q in enumerate(qs)})
def advance():
    global active
    if n == 1:
        submit()
    active += 1
fd = sys.stdin.fileno()
old = termios.tcgetattr(fd)
tty.setraw(fd)
signal.signal(signal.SIGWINCH, draw)
try:
    draw()
    while True:
        data = os.read(fd, 1024).decode('utf-8', 'replace')
        with open(keys_log, 'a') as f:
            f.write(json.dumps(data) + '\n')
        received += 1
        if 'close' in flags and received == 1:
            finish({'_rejected': name}, error=True)  # Esc at the device, as cx's first key arrives
        if ('blink' in flags or 'longblink' in flags) and received == 1:
            sys.stdout.write('\x1b[H\x1b[2J'); sys.stdout.flush()  # a full redraw; the key is lost
            time.sleep(2.5 if 'longblink' in flags else 1.2)
            draw()
            continue
        if name == 'two-swap' and received == 2:
            load('swapped')  # another dialog arrives in its place
            draw()
            continue
        if data == '\x1b':
            finish({'_rejected': name}, error=True)  # Esc: Claude writes a rejection
        if data == '\x03':
            sys.exit(0)  # a close that writes nothing
        i = 0
        while i < len(data):
            q = qs[active] if active < n else None
            s = st[active] if active < n else None
            if data.startswith('\x1b[', i) and i + 2 < len(data):
                k = data[i + 2]; i += 3
                if k in 'AB' and q is not None:
                    top = rows(q) + (1 if q['multiSelect'] else 0) - 1
                    s['cursor'] = max(0, min(top, s['cursor'] + (1 if k == 'B' else -1)))
                elif k in 'CD' and n > 1:
                    active = max(0, min(n, active + (1 if k == 'C' else -1)))
                    if active < n:
                        st[active]['cursor'] = 0
                continue
            c = data[i]; i += 1
            if q is None:
                if c in '\r\n':
                    submit()
                continue
            other = rows(q) - 1
            if c in '\r\n':
                if q['multiSelect']:
                    if s['cursor'] == other:
                        s['cursor'] = rows(q)
                    elif s['cursor'] == rows(q):
                        picked = [q['options'][j]['label'] for j in sorted(s['checked']) if j < other]
                        if other in s['checked'] and s['typed']:
                            picked.append(s['typed'])
                        s['answer'] = ', '.join(picked)
                        advance()
                elif s['cursor'] == other:
                    if s['typed']:
                        s['answer'] = s['typed']; advance()
                else:
                    s['answer'] = q['options'][s['cursor']]['label']; advance()
            elif s['cursor'] == other and c.isprintable():
                # On the free-text row every character is text, digits too (2.1.353).
                s['typed'] += c
                if q['multiSelect']:
                    s['checked'].add(other)
            elif c.isdigit():
                j = int(c) - 1
                if q['multiSelect'] and 0 <= j <= other:
                    s['checked'] ^= {j}
                elif not q['multiSelect'] and 0 <= j < other:
                    s['answer'] = q['options'][j]['label']; advance()
        draw()
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, old)
'''
(tmp / 'tui.py').write_text(TUI)
shutil.copy2(shutil.which('bash'), tmp / 'agent/claude')
(fake / 'claude').write_text(f'''#!/bin/sh
[ "$1" = --version ] && {{ echo "2.1.353 (fake)"; exit 0; }}
exec {tmp}/agent/claude -i
''')
(fake / 'claude').chmod(0o755)
# The fake agent: native record (pid, procStart, sessionId, status), a transcript, a "> "
# prompt; "ask NAME" opens that dialog, waiting until it closes.
(home / '.bashrc').write_text(rf'''
case "$0" in *claude) ;; *) return ;; esac
REC=$HOME/.claude/sessions/$$.json; mkdir -p "$HOME/.claude/sessions" "$HOME/.claude/projects/-proj"
START=$(cut -d' ' -f22 /proc/$$/stat)
SID=$(cat /proc/sys/kernel/random/uuid)
LOG=$HOME/.claude/projects/-proj/$SID.jsonl
printf '{{"type":"user","message":{{"role":"user","content":"hello"}}}}\n' > "$LOG"
rec() {{ printf '{{"pid":%d,"procStart":"%s","sessionId":"%s","cwd":"%s","status":"%s"}}' \
  $$ "$START" "$SID" "$PWD" "$1" > "$REC.tmp" && mv "$REC.tmp" "$REC"; }}
# Claude's input row (`❯` and a no-break space) with room below; a submitted line is
# echoed with a plain space.
box() {{ printf '\n\n\n\n\033[4A\033[s\xe2\x9d\xaf\xc2\xa0'; }}
rec idle; box
while IFS= read -r line; do
  printf '\033[u\033[J\xe2\x9d\xaf %s\n' "$line"
  # Claude logs a submitted prompt at once, before any dialog it leads to: that is what
  # tells `cx resume` it was taken, as the dialog hides the input box (lines here hold no
  # quote or backslash).
  printf '{{"type":"user","message":{{"role":"user","content":"%s"}}}}\n' "$line" >> "$LOG"
  case "$line" in
    ask\ *) rec waiting; python3 {tmp}/tui.py "${{line#ask }}" {KEYS} {ANSWERS} "$LOG";;
    *) rec busy; echo "GOT: $line"; sleep 0.3;;
  esac
  rec idle; box
done
exit
''')
env = dict(os.environ, HOME=str(home), XDG_STATE_HOME=str(home / '.local/state'),
           XDG_CONFIG_HOME=str(home / '.config'), XDG_CACHE_HOME=str(home / '.cache'),
           TMUX_TMPDIR=str(tmp / 'tmux'), SHELL='/bin/sh', TERM='xterm-256color',
           PATH=f"{fake}:{os.environ.get('PATH', '/usr/bin:/bin')}")
env.pop('TMUX', None)
env.pop('TMUX_PANE', None)
env.pop('CLAUDE_CONFIG_DIR', None)
SOCKET = home / '.local/state/cx/managed.sock'
failures = []
UP, DOWN, RIGHT, LEFT = '\x1b[A', '\x1b[B', '\x1b[C', '\x1b[D'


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


def session(sid):
    return next((s for s in json.loads(cx('sessions', '--json').stdout) if s['id'] == sid), None)


def until(cond, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if cond():
            return True
        time.sleep(0.25)
    return False


def settled(sid, activity):
    return until(lambda: (session(sid) or {}).get('activity') == activity, 20) and time.sleep(1.3) is None


def run_json(*args, extra=None):
    r = cx(*args, extra=extra)
    try:
        return r, json.loads(r.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        return r, {}


def keys():
    return [json.loads(l) for l in KEYS.read_text().splitlines()] if KEYS.exists() else []


def answers():
    return [json.loads(l) for l in ANSWERS.read_text().splitlines()] if ANSWERS.exists() else []


def refused(name, sid, says, *args, extra=None, sent=()):
    """Refused as JSON with exit 1, and exactly `sent` (default: nothing) reached the dialog."""
    before = len(keys())
    r, out = run_json('answer', sid, *args, extra=extra)
    check(f'{name}: refused as JSON, exit 1', r.returncode == 1 and out.get('answered') is False
          and says in (out.get('why') or ''), r.stdout + r.stderr)
    time.sleep(0.5)
    check(f'{name}: ' + ('no key reached the dialog' if not sent else f'only {list(sent)!r} reached it'),
          keys()[before:] == list(sent), str(keys()[before:]))
    return out


def answered(name, sid, sent, *args, **want):
    before = len(keys())
    r, out = run_json('answer', sid, *args)
    check(f'{name}: answered', r.returncode == 0 and out.get('answered') is True
          and all(out.get(k) == v for k, v in want.items()), r.stdout + r.stderr)
    check(f'{name}: the keys {sent!r}', keys()[before:] == sent, str(keys()[before:]))
    return out


def question(sid):
    r, p = run_json('question', sid)
    return r, p, p.get('questions') or [{}, {}]


def run():
    sid = json.loads(cx('new', '--provider', 'claude', '--directory', str(proj),
                        '--name', 'asker').stdout)['id']
    check('the fake Claude is listed', until(lambda: session(sid), 30))
    settled(sid, 'idle')
    me = session(sid)
    pane = tm('display-message', '-p', '-t', me['terminal']['session_id'], '#{pane_id}').strip()

    def device(*names):
        """The person at the device presses keys (tmux send-keys, no attached client)."""
        for k in names:
            tm('send-keys', '-t', pane, k)
            time.sleep(0.4)
        time.sleep(0.8)

    def ask(name):
        # A case that failed may have left its dialog open, and `cx resume` refuses then:
        # close it, so one failure is not every later case's too.
        if (session(sid) or {}).get('activity') != 'idle':
            close()
        t0 = time.monotonic()
        r, out = run_json('resume', sid, f'ask {name}')
        # Confirmed from the log within seconds; never the full submit wait (60 s), which
        # over this fixture's 20-odd dialogs ran past the regression runner's 600 s.
        check(f'ask {name}: sent, confirmed in seconds', r.returncode == 0 and out.get('sent') is True
              and time.monotonic() - t0 < 15, '%.1f s: %s' % (time.monotonic() - t0, r.stdout + r.stderr))
        if not settled(sid, 'waiting'):
            check(f'ask {name}: its dialog opened', False, str(session(sid)))

    def close():
        device('C-c')
        settled(sid, 'idle')

    # --- nothing open ---
    r, out = run_json('question', sid)
    check('idle: no question, exit 1', r.returncode == 1 and out.get('question', 1) is None
          and 'not waiting' in (out.get('why') or ''), r.stdout + r.stderr)
    r, out = run_json('question', 'cx-' + '0' * 64)
    check('unknown id: no question', r.returncode == 1 and 'not a session' in (out.get('why') or ''),
          r.stdout + r.stderr)

    # --- a two-question dialog; the person answers question 1 there first (B1) ---
    ask('two')
    r, p, q = question(sid)
    check('question: exit 0, provider, identity of question 1', r.returncode == 0
          and p.get('provider') == 'claude' and (p.get('tool_use') or '').startswith('ask-')
          and (p.get('tool_use') or '').split('-')[2:3] == ['1'] and p.get('current') == 1, str(p))
    check('question: the open question in full', q[0] == {
        'question': 'Pick a color', 'header': 'Color', 'multiSelect': False, 'answered': False,
        'options': [{'label': c, 'description': c} for c in ('Red', 'Green', 'Blue')]}, str(q[0]))
    check('question: the next one by its header only', q[1] == {
        'question': None, 'header': 'Toppings', 'multiSelect': None, 'options': None,
        'answered': False}, str(q[1]))
    t1 = p.get('tool_use', '')
    stale = 'ask-' + '0' * 16 + '-1-' + '0' * 16
    refused('not a cx question id', sid, 'not a tool_use from `cx question`', '--tool-use',
            'toolu_01abc', '--option', '1')
    refused('a stale tool_use', sid, 'its question is now', '--tool-use', stale, '--option', '2')
    refused('an option out of range', sid, 'not one of its 3', '--tool-use', t1, '--option', '7')
    refused('two options for a single-select', sid, 'takes one option', '--tool-use', t1,
            '--option', '1', '--option', '2')
    refused('--question for one never shown', sid, 'showed is 1', '--tool-use', t1,
            '--question', '2', '--option', '1')
    refused('--other with a tab', sid, 'no tabs', '--tool-use', t1, '--other', 'a\tb')
    refused('--other with a bidi control', sid, 'bidi', '--tool-use', t1, '--other', 'ab\u202ec')
    device('1')
    refused('question 1 answered at the device, then relayed', sid, 'answered on screen already',
            '--tool-use', t1, '--option', '2')
    r, p, q = question(sid)
    check('question 2 now has its own identity', p.get('current') == 2 and p.get('tool_use') != t1
          and q[0].get('answered') is True and q[1].get('multiSelect') is True, str(p))
    answered('the last question: ticks, the cursor to Next, Enter, Submit', sid,
             ['1', '3', DOWN, DOWN, DOWN, DOWN, '\r', '\r'], '--tool-use', p.get('tool_use', ''),
             '--option', '1', '--option', '3', submitted=True, tool_use='toolu_fake_1', remaining=0)
    check('the dialog got the answers', answers()[-1:] == [
        {'Pick a color': 'Red', 'Pick toppings': 'Cheese, Olives'}], str(answers()))
    settled(sid, 'idle')
    r, out = run_json('question', sid)
    check('after the answer: no question', r.returncode == 1 and out.get('question', 1) is None,
          r.stdout)

    # --- the person moved to another tab: cx switches back to the question shown; a
    # refused choice switches back again (m2) ---
    ask('two')
    _, p, _ = question(sid)
    device('Right')
    out = answered('question 1 while question 2 is open there', sid, [LEFT, '3'],
                   '--tool-use', p.get('tool_use', ''), '--option', '3', submitted=False, remaining=1)
    _, p, q = question(sid)
    check('question 2 is next', p.get('current') == 2 and q[0].get('answered') is True, str(p))
    t2 = p.get('tool_use', '')
    refused('an option out of range on the open question', sid, 'not one of its 3',
            '--tool-use', t2, '--option', '7')
    device('Left')
    refused('an option out of range after switching: switched back', sid, 'back on question 1',
            '--tool-use', t2, '--option', '7', sent=(RIGHT, LEFT))
    answered('question 2 from question 1', sid, [RIGHT, '2', DOWN, DOWN, DOWN, DOWN, '\r', '\r'],
             '--tool-use', t2, '--option', '2', submitted=True, tool_use='toolu_fake_2')
    check('the dialog got them', answers()[-1:] == [
        {'Pick a color': 'Blue', 'Pick toppings': 'Ham'}], str(answers()))
    settled(sid, 'idle')

    # --- Esc writes a rejection: the same dialog asked again is a new one ---
    ask('one')
    _, v, _ = question(sid)
    device('Escape')
    check('Esc: the rejection is in the log', answers()[-1:] == [{'_rejected': 'one'}], str(answers()))
    settled(sid, 'idle')
    ask('one')
    _, v2, _ = question(sid)
    check('asked again after Esc: another identity', v2.get('tool_use') not in (None, v.get('tool_use')),
          str(v2))
    refused('the dialog before the Esc', sid, 'its question is now', '--tool-use', v.get('tool_use', ''),
            '--option', '1')

    # --- M1: a close that writes nothing, then the same header with other options ---
    close()
    ask('one-swapped')
    refused('the same header, other options', sid, 'not the one `cx question` showed',
            '--tool-use', v2.get('tool_use', ''), '--option', '1')
    _, w, _ = question(sid)
    answered('free text starting with a digit', sid, [DOWN, DOWN, '2 servers', '\r'],
             '--tool-use', w.get('tool_use', ''), '--other', '2 servers', submitted=True,
             tool_use='toolu_fake_4')
    check('the dialog got the text', answers()[-1:] == [{'Which target?': '2 servers'}], str(answers()))
    settled(sid, 'idle')

    # --- one multi-select question: its row is Submit ---
    ask('pets')
    _, p, _ = question(sid)
    answered('a single multi-select', sid, ['2', DOWN, DOWN, DOWN, DOWN, '\r'],
             '--tool-use', p.get('tool_use', ''), '--option', '2', submitted=True,
             tool_use='toolu_fake_5')
    check('the dialog got it', answers()[-1:] == [{'Which pets?': 'Dog'}], str(answers()))
    settled(sid, 'idle')

    def next_id():
        return 'toolu_fake_%d' % (len(answers()) + 1)

    def prompt_line():
        rows = [l for l in tm('capture-pane', '-p', '-t', pane).splitlines() if l.strip()]
        return rows[-1] if rows else ''

    # --- M4: the open call is in the log before the answer (something else was logged
    # while the dialog was open), on a dialog of two and of one ---
    ask('two!logged')
    device('2')
    _, p, _ = question(sid)
    want, t0 = next_id(), time.monotonic()
    answered('logged early: the last of two questions', sid, ['1', DOWN, DOWN, DOWN, DOWN, '\r', '\r'],
             '--tool-use', p.get('tool_use', ''), '--option', '1', submitted=True, tool_use=want)
    check('logged early: confirmed from the log, not after the full wait', time.monotonic() - t0 < 10,
          '%.1f s' % (time.monotonic() - t0))
    settled(sid, 'idle')
    ask('one!logged')
    _, p, _ = question(sid)
    want = next_id()
    answered('logged early: one question', sid, ['1'], '--tool-use', p.get('tool_use', ''),
             '--option', '1', submitted=True, tool_use=want)
    settled(sid, 'idle')

    # --- B2: the person closes the dialog (Esc) as cx's first key arrives: no key after it,
    # so nothing reaches the agent's prompt ---
    ask('pets!close')
    _, p, _ = question(sid)
    out = refused('closed at the device after the first tick', sid, 'cancelled at the device',
                  '--tool-use', p.get('tool_use', ''), '--option', '1', '--option', '3', sent=('1',))
    why = out.get('why') or ''
    check('closed after the first tick: "1 key sent", not "part-answered"',
          why.startswith('1 key sent; its dialog closed') and 'part-answered' not in why, why)
    settled(sid, 'idle')
    check('closed after the first tick: its prompt is untouched', prompt_line() == '❯\xa0',
          repr(prompt_line()))
    ask('one!close')
    _, p, _ = question(sid)
    refused('closed at the device before the typed answer', sid, 'cancelled at the device',
            '--tool-use', p.get('tool_use', ''), '--other', 'hello', sent=(DOWN,))
    settled(sid, 'idle')
    check('closed before the typed answer: its prompt is untouched', prompt_line() == '❯\xa0',
          repr(prompt_line()))

    # --- m6: Esc at the device as cx's answering key arrives: a rejection, not an answer ---
    ask('one!reject')
    _, p, _ = question(sid)
    refused('rejected with the last key', sid, 'did not reach the agent',
            '--tool-use', p.get('tool_use', ''), '--option', '1', sent=('1',))
    settled(sid, 'idle')

    # --- m8: the screen redraws for a moment and the key is lost: not "submitted" ---
    ask('one!blink')
    _, p, _ = question(sid)
    refused('a redraw that lost the key', sid, 'did not show on its screen',
            '--tool-use', p.get('tool_use', ''), '--option', '1', sent=('1',))
    close()

    # --- m10: a longer redraw is taken for a close, but the log never confirms and the
    # dialog is back: not submitted ---
    ask('one!longblink')
    _, p, _ = question(sid)
    refused('a long redraw that lost the key', sid, 'its dialog is still open',
            '--tool-use', p.get('tool_use', ''), '--option', '1', sent=('1',))
    close()

    # --- m9: the log cannot be read after the keys: the why still says they went in ---
    ask('one!unlog')
    _, p, _ = question(sid)
    out = refused('a log unreadable after the answer', sid, 'its log could not be read',
                  '--tool-use', p.get('tool_use', ''), '--option', '1', sent=('1',))
    check('an unreadable log: the why says the key went in',
          (out.get('why') or '').startswith('1 key sent'), str(out))
    check('the transcript is back', until(
        lambda: not list(home.glob('.claude/projects/-proj/*.away')), 20))
    settled(sid, 'idle')

    # --- m7: the same labels asked again with other descriptions ---
    ask('one')
    _, p, _ = question(sid)
    close()
    ask('one-desc')
    refused('the same labels, other descriptions', sid, 'not the one `cx question` showed',
            '--tool-use', p.get('tool_use', ''), '--option', '1')
    close()

    # --- n8: --option with --other is refused as JSON like every other refusal ---
    refused('--option with --other', sid, 'give --option or --other', '--tool-use', stale,
            '--option', '1', '--other', 'x')
    # --- n9: so are arguments missing or not numbers ---
    refused('no --tool-use', sid, 'give --tool-use', '--option', '1')
    refused('a word for --option', sid, '--option abc: not a number', '--tool-use', stale,
            '--option', 'abc')
    refused('a negative --option', sid, '--option -1: not a number', '--tool-use', stale,
            '--option', '-1')

    # --- another dialog arrives while cx switches tabs: no choosing key ---
    ask('two-swap')
    _, p, _ = question(sid)
    device('Right')
    refused('the dialog replaced after the first key', sid, 'its dialog changed',
            '--tool-use', p.get('tool_use', ''), '--option', '1', sent=(LEFT,))
    close()

    # --- a dialog already on its Submit step ---
    ask('two')
    _, p, _ = question(sid)
    device('1', '1', 'Down', 'Down', 'Down', 'Down', 'Enter')
    r, out = run_json('question', sid)
    check('on its Submit step: no question', r.returncode == 1
          and 'Submit step' in (out.get('why') or ''), r.stdout)
    refused('an answer on the Submit step', sid, 'answered on screen already',
            '--tool-use', p.get('tool_use', ''), '--option', '1')
    close()

    # --- a row after the free-text row ---
    ask('extra')
    r, out = run_json('question', sid)
    check('an extra row: no question', r.returncode == 1
          and 'last row is not its free-text row' in (out.get('why') or ''), r.stdout)
    refused('an answer to the extra-row dialog', sid, 'last row is not its free-text row',
            '--tool-use', stale, '--option', '1')
    close()

    # --- a pane taller than cx reads ---
    tm('resize-window', '-t', me['terminal']['session_id'], '-y', '80')
    ask('one')
    r, out = run_json('question', sid)
    check('80 rows: refused as cut off', r.returncode == 1
          and 'cx reads the first 60' in (out.get('why') or ''), r.stdout)
    tm('resize-window', '-t', me['terminal']['session_id'], '-y', '24')
    time.sleep(1)

    # --- its own terminal; someone typing ---
    _, p, _ = question(sid)
    number = me['terminal']['session_id'].lstrip('$')
    inside = {'TMUX': f"{SOCKET},{me['terminal']['server_pid']},{number}", 'TMUX_PANE': pane}
    refused('its own terminal', sid, 'this terminal itself', '--tool-use', p.get('tool_use', ''),
            '--option', '1', extra=inside)
    pid, fd = pty.fork()
    if pid == 0:
        os.execvpe('tmux', ['tmux', '-S', str(SOCKET), 'attach', '-t', me['terminal']['session_id']],
                   dict(env, TERM='xterm-256color'))
    try:
        time.sleep(1.5)
        os.write(fd, b'x')
        time.sleep(0.8)
        refused('someone typed in the last seconds', sid, 'someone typed',
                '--tool-use', p.get('tool_use', ''), '--option', '1')
    finally:
        os.kill(pid, signal.SIGTERM)
        os.waitpid(pid, 0)
        os.close(fd)
    close()
    r, out = run_json('answer', sid, '--tool-use', p.get('tool_use', ''), '--option', '1')
    check('idle: answer refused', r.returncode == 1 and 'not waiting' in (out.get('why') or ''),
          r.stdout + r.stderr)

    # --- not Claude ---
    sh = json.loads(cx('shell', '--detach', str(proj), '-n', 'sh').stdout)['id']
    until(lambda: session(sh), 20)
    r, out = run_json('question', sh)
    check('a shell: not supported', r.returncode == 1
          and 'not supported for shell' in (out.get('why') or ''), r.stdout)
    for i in (sh, sid):
        cx('kill', i, '--yes')


try:
    run()
finally:
    if SOCKET.exists():
        tm('kill-server')
    shutil.rmtree(tmp, ignore_errors=True)

print(f'{len(failures)} failed' if failures else 'all passed')
sys.exit(1 if failures else 0)
