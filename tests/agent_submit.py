#!/usr/bin/env python3
"""A prompt cx types is submitted exactly once, or cx says plainly that it was not, and
never leaves its own text behind as a draft that blocks the next send. In tests/isolate.sh
with a private HOME, state and tmux dir.

The fake Claude (python copied as `claude`) behaves like Claude Code 2.1.353's TUI where
it matters (seen live, /tmp/cx-submit-rereview/LIVE.md): it writes Claude's native session
record and transcript, and draws its input box between two rules with the live row as `❯` +
no-break space, a footer under it and echoed prompts (`❯ ` + plain space) above. The box
shows at most 7 rows and scrolls a longer prompt, saying `─── ↑ N more ───` in its top
rule, so the `❯` row leaves the screen (a single line of ~550-800 chars at 80 columns).
A multi-line or long paste collapses to `[Pasted text #N +L lines]`; so does one big read
that is not bracketed (Claude goes by timing), and a later read is typed text after it
(`[Pasted text #2]3 abc123 …`, a 4.6 KiB line sent in two parts).

Set in ~/fake.json, read at its start (a pane gets the tmux server's environment, not the
caller's): it can say it is idle a while before it draws its input box (`box_lag_secs`),
lose an Enter that comes soon after other input (`swallow_ms`), as Claude loses an Enter
while it starts up, and draw no input box for a while once input arrives (`hide_secs`). A
submitted prompt goes to the transcript verbatim, placeholders expanded.

A loaded machine is made with tmux itself, not a hook in cx: an `after-send-keys` hook on
the fixture's server runs `sleep` after the keys went in (`load()`), so each pane input's
tmux client ends late, the way it does at load 50: a client cx stops waiting on still
delivers its keys (the original code gives up: "preview timed out"). A pane input that
also lists the clients (`send-keys ; list-clients ; display-message -p cx-typing-listed`
in one command list) sleeps in an `after-display-message` hook instead, after the whole
list: tmux runs a client's command list without pausing between its commands, however
loaded the machine, so a sleep between them would be the fixture's own. An
`after-list-clients` hook makes listing the clients slow (`slow()`), so a screen read cannot
tell whether someone typed, and an `after-capture-pane` hook makes a screen read fail now and
then (the peers' "preview timed out" on `cx send`, `cx resume` and `--replace`). A person types through an attached tmux client (`person()`),
which is how tmux knows someone typed.

  python tests/agent_submit.py [path/to/cx]
"""
import fcntl, hashlib, json, os, pathlib, pty, shutil, signal, struct, subprocess, sys, tempfile, termios, threading, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import isolation  # noqa: E402

isolation.isolate()
ROOT = pathlib.Path(__file__).resolve().parent.parent
CX = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / 'target/debug/cx').resolve()
tmp = pathlib.Path(tempfile.mkdtemp(prefix='cx-sb-', dir='/tmp'))  # short: sun_path
home, fake, proj = tmp / 'home', tmp / 'bin', tmp / 'home/proj'
for d in (home, fake, proj, tmp / 'tmux', tmp / 'agent'):
    d.mkdir(parents=True, exist_ok=True)
py = pathlib.Path(os.path.realpath(sys.executable))
shutil.copy2(py, tmp / 'agent/claude')
(tmp / 'tui.py').write_text(r'''
import json, os, sys, termios, time, tty, uuid, select, hashlib, fcntl, struct, threading
home = os.environ['HOME']
rec_dir = os.path.join(home, '.claude/sessions'); os.makedirs(rec_dir, exist_ok=True)
REC = os.path.join(rec_dir, f'{os.getpid()}.json')
START = open(f'/proc/{os.getpid()}/stat').read().rsplit(')', 1)[1].split()[19]
SID = str(uuid.uuid4())
proj_dir = os.path.join(home, '.claude/projects/-proj'); os.makedirs(proj_dir, exist_ok=True)
LOG = os.path.join(proj_dir, SID + '.jsonl')
try:
    conf = json.load(open(os.path.join(home, 'fake.json')))
except OSError:
    conf = {}
SWALLOW = conf.get('swallow_ms', 0) / 1000
READY = conf.get('ready_secs', 0)
HIDE = conf.get('hide_secs', 0)
TORN = conf.get('torn_ms', 0) / 1000
LOG_LAG = conf.get('log_lag_secs', 0)
STALE = conf.get('stale_enter', False)
STALL = conf.get('stall_secs', 0)  # once, right after drawing typed text: reads nothing
TICK = conf.get('tick', False)  # with text in the box its footer counts, as Claude's agent
# rows do (`cx resume` types into no session whose screen never rests)
ticks = 0
hide_until = None
def rec(status):
    with open(REC + '.tmp', 'w') as f:
        json.dump({'pid': os.getpid(), 'procStart': START, 'sessionId': SID,
                   'cwd': os.getcwd(), 'status': status}, f)
    os.replace(REC + '.tmp', REC)
def log(kind, text):
    with open(LOG, 'a') as f:
        f.write(json.dumps({'type': kind, 'timestamp': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
                            'message': {'role': kind, 'content': text}}) + '\n')
out = sys.stdout
def w(s):
    out.write(s); out.flush()
fd = sys.stdin.fileno()
tty.setraw(fd)
w('\x1b[?2004h')
w('starting...\r\n')
time.sleep(READY)
rec('idle')
time.sleep(conf.get('box_lag_secs', 0))  # says idle before its input box is drawn
buf = []          # items: str (typed) or ('paste', n)
pastes = {}
hist = []         # rows above the box: echoed prompts and replies
last_input = 0.0
def size():
    try:
        r, c, _, _ = struct.unpack('HHHH', fcntl.ioctl(1, termios.TIOCGWINSZ, b'\0' * 8))
        return (r or 24), (c or 80)
    except (OSError, SystemError):
        return 24, 80
def shown():
    def tag(n):
        lines = pastes[n].count(chr(10))
        return f'[Pasted text #{n} +{lines} lines]' if lines else f'[Pasted text #{n}]'
    return ''.join(x if isinstance(x, str) else tag(x[1]) for x in buf)
def text():
    return ''.join(x if isinstance(x, str) else pastes[x[1]] for x in buf)
def draw():
    H, W = size()
    if hide_until and time.monotonic() < hide_until:
        w('\x1b[H\x1b[2J  (busy redrawing)')
        return
    t, wide = shown(), W - 4
    parts = [t[i:i + wide] for i in range(0, len(t), wide)] or ['']
    rows = ['\u276f\u00a0' + parts[0]] + ['  ' + p for p in parts[1:]]
    hidden = max(0, len(rows) - 7)
    rows = rows[hidden:]
    top = (f'\u2500\u2500\u2500 \u2191 {hidden} more ' if hidden else '').ljust(W - 7, '\u2500') + ' name \u2500'
    box = [top] + rows + ['\u2500' * W, '  \u23f5\u23f5 bypass permissions on' + (f' {ticks}s' if TICK else '')]
    room = H - len(box)
    above = (hist[-room:] if room > 0 else [])
    above = above + [''] * (room - len(above))
    x = len(rows[-1]) if t else 2
    w('\x1b[H\x1b[2J' + '\r\n'.join(above + box) + f'\x1b[{H - 2};{x + 1}H')
def paste(s):
    global last_input
    if '\n' in s or len(s) > 800:
        n = len(pastes) + 1; pastes[n] = s; buf.append(('paste', n))
    else:
        buf.append(s)
    last_input = time.monotonic()
import signal
signal.signal(signal.SIGWINCH, lambda *a: draw())  # re-wraps the box, as Claude does
draw()
pending = b''
while True:
    r, _, _ = select.select([fd], [], [], 0.2)
    if not r:
        if hide_until and time.monotonic() >= hide_until:
            hide_until = 0; draw()
        if TICK and buf:
            ticks += 1; draw()
        continue
    data = os.read(fd, 65536)
    if not data:
        break
    if HIDE and hide_until is None:
        hide_until = time.monotonic() + HIDE
    data = pending + data; pending = b''
    at_read = text()  # what a stale-state Enter handler submits (`stale_enter`)
    # A big read that is not bracketed is a paste too (Claude goes by timing); what comes
    # in a later read is typed after it.
    if b'\x1b[200~' not in data and b'\r' not in data and len(data) > 800:
        paste(data.decode(errors='replace')); draw(); continue
    i = 0
    while i < len(data):
        if data.startswith(b'\x1b[200~', i):
            end = data.find(b'\x1b[201~', i)
            if end < 0:
                pending = data[i:]; break
            paste(data[i + 6:end].decode(errors='replace').replace('\r', '\n'))
            i = end + 6; draw(); continue
        c = data[i:i + 1]
        if c == b'\r':
            if SWALLOW and time.monotonic() - last_input < SWALLOW:
                i += 1; continue      # still taking the paste in: this Enter is lost
            t = text() or (at_read if STALE else '')
            if t:
                rec('busy')
                if LOG_LAG:
                    threading.Timer(LOG_LAG, log, ('user', t)).start()
                else:
                    log('user', t)
                hist.append('\u276f ' + shown()[:60])
                hist.append(f'GOT {len(t)} {hashlib.sha256(t.encode()).hexdigest()[:12]}')
                if TORN and buf:
                    # A frame caught mid-redraw: the box half cleared, for a moment.
                    keep = shown()[:max(1, len(shown()) // 2)]
                    buf[:] = [keep]; draw(); time.sleep(TORN)
                buf.clear()
                draw()
                time.sleep(0.6 + LOG_LAG)
                log('assistant', [{'type': 'text', 'text': 'done'}])
                rec('idle')
        elif c == b'\x7f':
            if buf:
                last = buf.pop()
                if isinstance(last, str) and len(last) > 1:
                    buf.append(last[:-1])
        elif c in (b'\x03', b'\x15'):   # Ctrl+C (as Claude's) or Ctrl+U empties the box
            buf.clear()
        elif c >= b' ' or c == b'\t':
            # Multi-byte UTF-8 kept whole.
            j = i + 1
            while j < len(data) and 0x80 <= data[j] < 0xc0:
                j += 1
            buf.append(data[i:j].decode(errors='replace')); i = j
            last_input = time.monotonic(); draw()
            if STALL and i >= len(data):
                time.sleep(STALL); STALL = 0  # starved of CPU: its input waits
            continue
        i += 1
        draw()
''')

(fake / 'claude').write_text(f'''#!/bin/sh
[ "$1" = --version ] && {{ echo "2.1.0 (fake)"; exit 0; }}
PYTHONHOME={sys.base_prefix} exec {tmp}/agent/claude -I {tmp}/tui.py
''')
(fake / 'claude').chmod(0o755)
env = dict(os.environ, HOME=str(home), XDG_STATE_HOME=str(home / '.local/state'),
           XDG_CONFIG_HOME=str(home / '.config'), XDG_CACHE_HOME=str(home / '.cache'),
           TMUX_TMPDIR=str(tmp / 'tmux'), SHELL='/bin/sh', TERM='xterm-256color',
           PATH=f"{fake}:{os.environ.get('PATH', '/usr/bin:/bin')}")
env.pop('TMUX', None)
env.pop('TMUX_PANE', None)
SOCKET = home / '.local/state/cx/managed.sock'
failures = []


def check(name, ok, detail=''):
    print(('ok   ' if ok else 'FAIL ') + name + (f'  ({detail})' if detail and not ok else ''),
          flush=True)
    if not ok:
        failures.append(name)


def cx(*args, extra=None, timeout=180):
    return subprocess.run([str(CX), *args], env=dict(env, **(extra or {})), cwd=proj,
                          capture_output=True, text=True, timeout=timeout)


def tm(*args):
    assert str(SOCKET).startswith(str(tmp)), 'only the fixture server'
    return subprocess.run(['tmux', '-S', str(SOCKET), *args], env=env, capture_output=True,
                          text=True, timeout=10).stdout


def session(sid):
    # A busy server can fail one listing: read it again. One that succeeds is always JSON.
    for _ in range(3):
        r = cx('sessions', '--json')
        if r.returncode == 0:
            return next((s for s in json.loads(r.stdout) if s['id'] == sid), None)
        time.sleep(2)
    return None


def until(cond, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if cond():
            return True
        time.sleep(0.25)
    return False


def screen(sid):
    s = session(sid)
    return tm('capture-pane', '-p', '-t', s['terminal']['session_id']) if s else ''


def idle(sid):
    return until(lambda: (session(sid) or {}).get('activity') == 'idle', 20) and time.sleep(1.2) is None


def prompts(sid):
    """The user turns in its transcript, verbatim."""
    files = list((home / '.claude/projects').glob('*/*.jsonl'))
    s = session(sid)
    conv = s and s.get('conversation')
    out = []
    for f in files:
        if conv and f.stem == conv:
            for line in f.read_text().splitlines():
                v = json.loads(line)
                if v['type'] == 'user':
                    out.append(v['message']['content'])
    return out


def last_json(r):
    try:
        return json.loads(r.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        return {}


def input_row(sid, tsid=None):
    """What Claude's input box holds, its rows joined (scrolled or not); `tsid` (its tmux
    session) reads it without a listing."""
    lines = tm('capture-pane', '-p', '-t', tsid).splitlines() if tsid else screen(sid).splitlines()
    rules = [i for i, l in enumerate(lines) if l.startswith('\u2500')]
    if len(rules) < 2:
        return ''
    rows = [l.strip() for l in lines[rules[-2] + 1:rules[-1]]]
    if rows and rows[0].startswith('\u276f'):
        rows[0] = rows[0][1:].strip()
    return ' '.join(r for r in rows if r)


LONG = ('Long single-line prompt for the hub, verbatim please: ' + 'abc123 ' * 200).strip()
MULTI = 'First line of a plan.\n\n- step one: read\n- step two: fix\nLast line.'


def single(n, word):
    head = f'A single line, verbatim please ({word}): '
    return (head + 'abc123 ' * n)[:n].rstrip()


def fake(**conf):
    (home / 'fake.json').write_text(json.dumps(conf))


LOAD = tmp / 'load'
# $1: S (after send-keys) or D (after display-message). A pane input that lists the
# clients with its keys (its tmux client's arguments end with the marker) sleeps after
# the whole list (D), any other after its keys (S).
(tmp / 'hook.sh').write_text(f'''f={LOAD}
[ -s "$f" ] || exit 0
listed=$(pgrep -f -- "{home}/.local/state/cx/managed.sock if-shell .*cx-typing-listed" >/dev/null && echo 1)
[ "$1" = S ] && [ -n "$listed" ] && exit 0
[ "$1" = D ] && [ -z "$listed" ] && exit 0
set -- $(cat "$f")
d=$1
[ $# -gt 1 ] && {{ shift; echo "$*" > "$f"; }}
sleep "$d"
''')


def load(*secs):
    """Each pane input's tmux client ends this many seconds after its keys went in: one
    value per input in turn, the last for all after it (none: no delay)."""
    LOAD.write_text(' '.join(str(x) for x in secs))


def launch(name, *args, extra=None):
    r = cx('claude', '--detach', str(proj), '-n', name, *args, extra=extra)
    return json.loads(r.stdout.splitlines()[0])['id'] if r.stdout else None


def clear_box(sid):
    load()
    tm('send-keys', '-t', session(sid)['terminal']['session_id'], 'C-u')
    idle(sid)


SLOW, SLOW_CAPTURE = tmp / 'slow', tmp / 'slow-capture'
(tmp / 'every.sh').write_text("""f=$1
[ -s "$f" ] || exit 0
n=$(cat "$f.n" 2>/dev/null || echo 0); n=$((n+1)); echo $n > "$f.n"
set -- $(cat "$f")
[ $((n % $2)) = 0 ] && sleep "$1"
exit 0
""")


def slow(secs=None, every=1, what=SLOW):
    """Every `every`th `list-clients` (or with `what=SLOW_CAPTURE`, `capture-pane`) ends
    `secs` late, past cx's 750 ms bound on each tmux call of a screen read; none: no delay."""
    what.write_text('' if secs is None else f'{secs} {every}')


class person:
    """A person at an attached tmux client (80x24) of tmux session `tsid`: what they type
    is client activity, as tmux knows it."""
    def __init__(self, tsid):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execvpe('tmux', ['tmux', '-S', str(SOCKET), 'attach', '-t', tsid],
                       dict(env, TERM='xterm-256color'))
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 80, 0, 0))
        self.reader = threading.Thread(target=self.drain, daemon=True)
        self.reader.start()
        time.sleep(1.5)

    def drain(self):
        # Its screen, read and dropped, so the client never blocks on a full pty.
        try:
            while os.read(self.fd, 65536):
                pass
        except OSError:
            pass

    def type(self, text):
        os.write(self.fd, text.encode())

    def leave(self):
        # SIGKILL: nobody reads the client's terminal, so it can block writing a redraw to a
        # full pty and never get to a SIGTERM.
        os.kill(self.pid, signal.SIGKILL)
        os.waitpid(self.pid, 0)
        # The reader ends with the client. Closed under it, the number goes to the next
        # `cx` call's pipe and the reader eats that output.
        self.reader.join(10)
        assert not self.reader.is_alive(), 'the client is gone but its terminal is still open'
        os.close(self.fd)


def sent_once(name, sid, text, r, before):
    out = last_json(r)
    got = until(lambda: len(prompts(sid)) > before, 15)
    time.sleep(1)  # a second submit would show by now
    check(f'{name}: cx says it was sent', r.returncode == 0 and out.get('sent', True) is True,
          r.stdout + r.stderr)
    check(f'{name}: submitted exactly once, verbatim',
          got and prompts(sid)[before:] == [text.rstrip('\n')],
          repr([p[:40] for p in prompts(sid)[before:]]) + ' box=' + repr(input_row(sid)[:60]))
    check(f'{name}: no draft is left', input_row(sid) == '', repr(input_row(sid)[:60]))


def run():
    fake()
    a = launch('plain')
    check('the fake Claude is listed and idle', until(lambda: session(a), 30) and idle(a))
    def hooks():
        tm('set-hook', '-g', 'after-send-keys', f'run-shell "sh {tmp}/hook.sh S"')
        tm('set-hook', '-g', 'after-display-message', f'run-shell "sh {tmp}/hook.sh D"')
        tm('set-hook', '-g', 'after-list-clients', f'run-shell "sh {tmp}/every.sh {SLOW}"')
        tm('set-hook', '-g', 'after-capture-pane', f'run-shell "sh {tmp}/every.sh {SLOW_CAPTURE}"')
    hooks()

    # --- a loaded machine: each pane input's tmux client outlasts the old 750 ms bound;
    # and prompts the way real Claude shows them: a 700-char line scrolls the box past its
    # `❯` row (N1), a 4.6 KiB line goes in two parts (N2) ---
    for name, text in (('short', 'a short prompt'), ('700-char line', single(700, 'N1')),
                       ('long single line', LONG), ('4600-char line', single(4600, 'N2')),
                       ('multi-line', MULTI)):
        before = len(prompts(a))
        load(1.2)
        r = cx('resume', a, text)
        load()
        sent_once(f'loaded, {name}', a, text, r, before)
        clear_box(a)

    # --- a person at an attached client scrolls the wheel or clicks right after cx typed
    # (F1): tmux counts that as client input, but it is not typing, so the prompt is
    # submitted once ---
    ts = session(a)['terminal']['session_id']
    for kind, keys in (('wheel', '\x1b[<64;10;5M\x1b[<65;10;5M'), ('click', '\x1b[<0;10;5M\x1b[<0;10;5m')):
        them = person(ts)
        try:
            time.sleep(6)  # attaching is not typing
            text = f'a prompt while someone uses the mouse ({kind})'
            before = len(prompts(a))
            load(3)
            p = subprocess.Popen([str(CX), 'resume', a, text], env=env, cwd=proj,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            until(lambda: input_row(a, ts) == text, 15)
            them.type(keys)
            out, err = p.communicate(timeout=120)
            load()
        finally:
            them.leave()
        sent_once(f'mouse {kind} after cx typed', a, text,
                  subprocess.CompletedProcess(p.args, p.returncode, out, err), before)
        clear_box(a)

    # --- a person's keys land among cx's (R1): a wheel or a click leaves the box holding
    # cx's whole text; anything else is theirs, so no Enter, and their words stay there ---
    def among(name, text, loads, wait, keys, mark):
        them = person(ts)
        try:
            time.sleep(6)
            before = len(prompts(a))
            load(*loads)
            p = subprocess.Popen([str(CX), 'resume', a, text], env=env, cwd=proj,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            wait()
            them.type(keys)
            out, err = p.communicate(timeout=120)
            load()
            time.sleep(3)  # a late Enter would have submitted by now
        finally:
            them.leave()
        got = prompts(a)[before:]
        check(f'{name}: their words are not submitted, cx says not sent',
              got == [] and last_json(subprocess.CompletedProcess(p.args, p.returncode, out, err))
              .get('sent') is False, repr([g[:60] for g in got]) + out + err)
        check(f'{name}: their words are not cleared', input_row(a, ts) != '' and
              (mark is None or mark in input_row(a, ts)), repr(input_row(a, ts)[:80]))
        clear_box(a)
    # B: they type while cx's 4.6 KiB line is between its two requests.
    among('typed between the parts of a long paste', single(4600, 'RRB'), (4, 4, 0),
          lambda: until(lambda: LOAD.read_text().strip() != '4 4 0', 30) and time.sleep(0.5),
          'MINE', None)  # collapsed into a paste tag; any text left means no Ctrl+C
    # P: they paste right after cx's short text, before it held still.
    among('a paste right after cx\'s text', 'cx short prompt here', (3,),
          lambda: until(lambda: input_row(a, ts) == 'cx short prompt here', 15),
          'PERSONPASTE ' * 80, None)
    # T: they type plain words right after it.
    among('words typed right after cx\'s text', 'cx short prompt two', (3,),
          lambda: until(lambda: input_row(a, ts) == 'cx short prompt two', 15),
          ' and mine', 'and mine')

    # --- a wheel or focus while a long prompt the box does not show whole goes in (N1): a
    # box scrolled past its `❯` row whose end is cx's, after cx's text went in one request,
    # is cx's alone; keys after it would show at its end ---
    WHEEL = '\x1b[<64;10;5M\x1b[<65;10;5M'
    def poke(name, text, loads, wait, keys):
        them = person(ts)
        try:
            time.sleep(6)
            before = len(prompts(a))
            load(*loads)
            p = subprocess.Popen([str(CX), 'resume', a, text], env=env, cwd=proj,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            wait()
            them.type(keys)
            out, err = p.communicate(timeout=120)
            load()
        finally:
            them.leave()
        return before, subprocess.CompletedProcess(p.args, p.returncode, out, err)
    scrolled = lambda: until(lambda: 'more' in tm('capture-pane', '-p', '-t', ts), 15) and time.sleep(0.3)
    for name, keys in (('W2: a wheel after a scrolled 700-char line', WHEEL),
                       ('W3: focus-in after a scrolled 700-char line', '\x1b[I')):
        text = single(700, name[:2])
        before, r = poke(name, text, (3,), scrolled, keys)
        sent_once(name, a, text, r, before)
        clear_box(a)
    # A 2000-char line goes in one request, not as a paste, yet Claude collapses it (one big
    # read): a lone `[Pasted text #N]` is cx's then too (R1).
    # In the box: an earlier prompt's may still show above it, and a wheel sent on that one
    # came before cx's text on a slow machine.
    collapsed = lambda: until(lambda: input_row(a, ts).startswith('[Pasted text'), 15) and time.sleep(0.3)
    for name, keys in (('W4: a wheel after a collapsed 2000-char line', WHEEL),
                       ('W5: focus-in after a collapsed 2000-char line', '\x1b[I')):
        text = single(2000, name[:2])
        before, r = poke(name, text, (3,), collapsed, keys)
        sent_once(name, a, text, r, before)
        clear_box(a)
    # W1: a wheel while a 4.6 KiB line is between its parts: tmux tells it from B's keys by
    # nothing, and the collapsed box hides both, so it is not submitted (a known limit), but
    # cx says there was input, not that someone typed, and leaves the text.
    text = single(4600, 'W1')
    before, r = poke('W1', text, (4, 4, 0),
                     lambda: until(lambda: LOAD.read_text().strip() != '4 4 0', 30) and time.sleep(0.5),
                     WHEEL)
    time.sleep(3)
    why = last_json(r).get('why') or ''
    check('W1: a wheel between a long paste\'s parts: not sent, said there was input',
          last_json(r).get('sent') is False and 'there was input' in why
          and 'someone typed' not in why, r.stdout + r.stderr)
    check('W1: nothing submitted, the text left there', prompts(a)[before:] == []
          and input_row(a, ts) != '', repr(input_row(a, ts)[:60]))
    clear_box(a)

    # --- a person's key lands just before cx's text (K1) or just before a long paste's end
    # marker (K2), after the last look cx took before that: a scrolled box hides it in front
    # of cx's text, a collapsed paste swallows it. The clients listed with cx's last part
    # show it, so no Enter and their key stays there. Traced with tmux's own hooks: each
    # `list-clients` (L) ends 0.5 s late, as on a loaded machine (under cx's 750 ms bound),
    # and the person types `Z` as one starts.
    TRACE = tmp / 'trace'
    (tmp / 'trace.sh').write_text(f'''echo "$1" >> {TRACE}
[ "$1" = L ] && sleep 0.5
exit 0
''')
    tm('set-hook', '-g', 'after-list-clients', f'run-shell "sh {tmp}/trace.sh L"')
    tm('set-hook', '-g', 'after-send-keys', f'run-shell "sh {tmp}/trace.sh S"')
    tm('set-hook', '-gu', 'after-display-message')

    def hidden(name, text, when):
        """`when(trace)`: whether the person types now, from the hooks seen so far."""
        them = person(ts)
        try:
            time.sleep(6)
            before = len(prompts(a))
            TRACE.write_text('')
            hit = []
            def watch():
                end = time.monotonic() + 60
                while time.monotonic() < end:
                    t = TRACE.read_text().split()
                    if when(t):
                        them.type('Z'); hit.append(''.join(t)); return
                    time.sleep(0.01)
            threading.Thread(target=watch, daemon=True).start()
            p = subprocess.Popen([str(CX), 'resume', a, text], env=env, cwd=proj,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            out, err = p.communicate(timeout=120)
            time.sleep(3)  # a late Enter would have submitted by now
        finally:
            them.leave()
        got = prompts(a)[before:]
        trace = ''.join(TRACE.read_text().split())
        check(f'{name}: the person typed during the trace', hit != [], trace)
        check(f'{name}: their key is not submitted, cx says not sent',
              not got and last_json(subprocess.CompletedProcess(p.args, p.returncode, out, err))
              .get('sent') is False,
              f'trace {trace} typed at {hit} submitted ' + repr([g[:40] for g in got]) + out + err)
        check(f'{name}: their key is not cleared', input_row(a, ts) != '',
              repr(input_row(a, ts)[:60]))
        clear_box(a)
    # K1: `Z` during step 1's read (the third L, the one that saw nobody typing), so it
    # reaches the pane before cx's 700-char line, which scrolls it out of view.
    hidden('K1: a key just before a scrolled 700-char line', single(700, 'K1'),
           lambda t: t.count('L') >= 3)
    # K2: `Z` during the first L after the paste's parts began: the old code's look right
    # before the end marker, so it reached the pane inside the paste; now the clients
    # listed with the end marker, so it lands after the paste (B and W1 have keys between
    # the parts).
    hidden('K2: a key just before a long paste\'s end marker', single(4600, 'K2'),
           lambda t: 'S' in t and 'L' in t[t.index('S'):])
    hooks()

    # --- the pane is in copy-mode (someone scrolled back to read; F2): cx types nothing
    # into it and waits; it never ends their view ---
    tm('copy-mode', '-t', ts)
    before = len(prompts(a))
    r = cx('resume', a, 'never typed into a scroll view, queue it')
    in_mode = tm('display-message', '-p', '-t', ts, '#{pane_in_mode}').strip()
    check('copy-mode: cx resume refuses, saying the pane is scrolled back',
          last_json(r).get('sent') is False and 'scroll/copy mode' in (last_json(r).get('why') or ''),
          r.stdout + r.stderr)
    check('copy-mode: their view is kept, nothing typed or submitted',
          in_mode == '1' and prompts(a)[before:] == [], in_mode + repr(prompts(a)[before:]))
    # ... and once they leave it, the prompt goes in and is submitted once.
    p = subprocess.Popen([str(CX), 'resume', a, 'typed once they left the scroll view'], env=env,
                         cwd=proj, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    time.sleep(4)
    check('copy-mode: nothing typed while it lasts', input_row(a, ts) == '', repr(input_row(a, ts)))
    tm('send-keys', '-t', ts, '-X', 'cancel')
    out, err = p.communicate(timeout=120)
    sent_once('copy-mode left', a, 'typed once they left the scroll view',
              subprocess.CompletedProcess(p.args, p.returncode, out, err), before)
    clear_box(a)

    # --- listing the clients is slow now and then (N3): a read that cannot tell whether
    # someone typed is read again, not taken as typing ---
    for k in range(3):
        before = len(prompts(a))
        slow(1, 2)
        r = cx('resume', a, f'slow list-clients now and then {k}')
        slow()
        sent_once(f'slow list-clients now and then #{k}', a, f'slow list-clients now and then {k}',
                  r, before)
        clear_box(a)
    # --- reading the screen is slow now and then (the peers' "preview timed out" on
    # `cx send` and `cx resume` at load 30-45): a read tmux was too slow for is read again ---
    for name, args in (('cx send', ('send', a)), ('cx resume', ('resume', a))):
        text = f'slow screen reads now and then, {name}'
        before = len(prompts(a))
        slow(1, 2, SLOW_CAPTURE)
        r = cx(*args, text)
        slow(what=SLOW_CAPTURE)
        sent_once(f'slow screen reads now and then, {name}', a, text, r, before)
        clear_box(a)
    # ... and always: cx cannot tell, so it types nothing.
    before = len(prompts(a))
    slow(1, 1)
    r = cx('resume', a, 'slow list-clients always')
    slow()
    out = last_json(r)
    check('slow list-clients always: not sent, nothing typed, said why',
          out.get('sent') is False and out.get('draft_left') is False
          and 'nothing typed' in (out.get('why') or '') and 'typing' in (out.get('why') or ''),
          r.stdout + r.stderr)
    time.sleep(1)
    check('slow list-clients always: the box is empty, nothing submitted',
          input_row(a) == '' and prompts(a)[before:] == [], repr(input_row(a)[:60]))
    clear_box(a)

    # --- one part of a long prompt fails (its tmux client outlasts cx's 15 s wait): the
    # rest is never typed, so no Enter may go; cx clears what it typed ---
    big = 'A prompt in three parts, verbatim or not at all: ' + ' '.join(
        f'w{i}' for i in range(2400))
    before = len(prompts(a))
    load(0, 16, 0)
    r = cx('resume', a, big)
    load()
    out = last_json(r)
    # draft_left: a timed-out part may still arrive after cx cleared the box (F5).
    check('a part fails: cx resume says not sent, cleared, text may still arrive',
          r.returncode == 1 and out.get('sent') is False and out.get('draft_left') is True
          and 'only part' in (out.get('why') or '') and 'cleared' in (out.get('why') or ''),
          r.stdout + r.stderr)
    time.sleep(2)
    check('a part fails: nothing, not a cut prompt, was submitted', prompts(a)[before:] == [],
          repr([len(p) for p in prompts(a)[before:]]))
    check('a part fails: the box is empty', input_row(a) == '', repr(input_row(a)[:60]))
    clear_box(a)

    # --- a TUI that loses an Enter right after other input: cx presses it again, never the
    # text ---
    fake(swallow_ms=900)
    b = launch('swallow')
    check('the swallowing fake is idle', until(lambda: session(b), 30) and idle(b))
    for name, text in (('short', 'one more prompt'), ('multi-line', MULTI)):
        before = len(prompts(b))
        r = cx('send', b, text)
        sent_once(f'swallowed Enter, {name}', b, text, r, before)
        idle(b)

    # --- a read caught mid-redraw after the Enter, with Claude's log lagging the screen
    # (F3): the submit is confirmed, not reported as "may have been submitted" ---
    fake(torn_ms=250, log_lag_secs=2)
    tn = launch('torn')
    check('the redrawing fake is idle', until(lambda: session(tn), 30) and idle(tn))
    for k in range(3):
        text = f'a prompt whose submit is drawn in two frames {k}'
        before = len(prompts(tn))
        r = cx('resume', tn, text)
        sent_once(f'torn frame after Enter #{k}', tn, text, r, before)
        idle(tn)
        time.sleep(1)

    # --- a Claude starved of CPU for 1.9 s once it drew cx's text, whose Enter handler
    # submits the text as it was when its input was read (F4): two Enters read together
    # would submit twice, so cx must not press a second one that soon ---
    fake(stale_enter=True, stall_secs=1.9)
    st = launch('starved')
    check('the starved fake is idle', until(lambda: session(st), 30) and idle(st))
    text = 'a prompt for a Claude that stalls'
    p = subprocess.Popen([str(CX), 'resume', st, text], env=env, cwd=proj,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    out, err = p.communicate(timeout=120)
    sent_once('starved after the first Enter', st, text,
              subprocess.CompletedProcess(p.args, p.returncode, out, err), 0)

    # --- a mouse that never rests over the window (12-24: a `/clear` sat in the box while its
    # user looked at it). tmux counts it as input, so every look sees some. A Claude that keeps
    # drawing would show typed keys, so cx submits; one that draws nothing may hold unread
    # keys, so cx does not, and says what held it back ---
    def restless(name, tick):
        fake(tick=tick)
        m = launch(name)
        check(f'{name}: the fake is idle', until(lambda: session(m), 30) and idle(m))
        ms = session(m)['terminal']['session_id']
        them = person(ms)
        stop = threading.Event()
        def move():
            while not stop.wait(0.2):
                them.type('\x1b[I')
        mover = threading.Thread(target=move, daemon=True)
        text = f'asked under a moving mouse ({name})'
        try:
            time.sleep(6)
            load(2, 0)  # the mouse moves before cx's first look at its text
            p = subprocess.Popen([str(CX), 'resume', m, text], env=env, cwd=proj,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            check(f'{name}: the text is in the box', until(lambda: input_row(m, ms) == text, 15))
            mover.start()
            out, err = p.communicate(timeout=120)
            load()
        finally:
            stop.set()
            if mover.is_alive():
                mover.join(5)
            them.leave()
        return m, text, subprocess.CompletedProcess(p.args, p.returncode, out, err)
    m1, text, r = restless('mouse-live', True)
    sent_once('a moving mouse, a Claude that draws', m1, text, r, 0)
    m2, text, r = restless('mouse-still', False)
    why = last_json(r).get('why') or ''
    check('a moving mouse, a Claude that draws nothing: not sent, says what held Enter back',
          last_json(r).get('sent') is False and prompts(m2) == []
          and 'there was input in its window' in why, r.stdout + r.stderr)

    # --- a session that ends while cx reads it is gone, not an error (12-23) ---
    r = cx('shell', '--detach', str(proj), '-n', 'closing')
    z = json.loads(r.stdout.splitlines()[0])['id']
    check('the closing shell is there', until(lambda: session(z), 20))
    tm('set-hook', '-g', 'after-display-message', f'kill-session -t ={z}')
    r = cx('wait', z, '--for', 'never shown', '--timeout', '20')
    tm('set-hook', '-gu', 'after-display-message')
    check('a session that ends during the look: gone, exit 3', r.returncode == 3,
          f'{r.returncode} ' + r.stdout + r.stderr)

    # --- a person types after cx's text while its Enter is being lost: no Enter after that,
    # so their half-written words are never submitted ---
    fake(swallow_ms=4000)
    f = launch('person')
    check('the slow-Enter fake is idle', until(lambda: session(f), 30) and idle(f))
    text = 'cx asks one thing'
    fs = session(f)['terminal']['session_id']
    them = person(fs)
    try:
        time.sleep(5)  # their attaching is not typing into it
        p = subprocess.Popen([str(CX), 'send', f, text], env=env, cwd=proj,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        until(lambda: input_row(f, fs) == text, 10)
        them.type(' and the person adds')
        _, err = p.communicate(timeout=120)
        time.sleep(5)  # past the fake's lost-Enter window: a late Enter would submit
    finally:
        them.leave()
    check('a person typed: cx send says not submitted, left there',
          p.returncode != 0 and 'left there' in err, err)
    check('a person typed: their words were never submitted', prompts(f) == [], repr(prompts(f)))
    check('a person typed: their words are still there',
          input_row(f) == text + ' and the person adds', repr(input_row(f)))

    # --- the pane is resized while an Enter is being lost (R2): the box re-wraps, the same
    # text, so cx presses Enter again and the prompt is submitted once ---
    fake(swallow_ms=4000)
    rz = launch('resized')
    check('the resized fake is idle', until(lambda: session(rz), 30) and idle(rz))
    zs = session(rz)['terminal']['session_id']
    them = person(zs)
    try:
        time.sleep(6)
        text = 'a prompt long enough to wrap differently at sixty columns than at eighty, ok'
        p = subprocess.Popen([str(CX), 'send', rz, text], env=env, cwd=proj,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        until(lambda: input_row(rz, zs).replace(' ', '') == text.replace(' ', ''), 15)
        time.sleep(1)
        fcntl.ioctl(them.fd, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 60, 0, 0))
        os.kill(them.pid, signal.SIGWINCH)
        out, err = p.communicate(timeout=120)
    finally:
        them.leave()
    sent_once('resized during a lost Enter', rz, text,
              subprocess.CompletedProcess(p.args, p.returncode, out, err), 0)
    # G2: the same with a box scrolled past its `❯` row: what it shows moves, its end is
    # still cx's.
    them = person(zs)
    try:
        time.sleep(6)
        text = single(700, 'G2')
        p = subprocess.Popen([str(CX), 'send', rz, text], env=env, cwd=proj,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        until(lambda: 'more' in tm('capture-pane', '-p', '-t', zs), 15)
        time.sleep(1)
        fcntl.ioctl(them.fd, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 60, 0, 0))
        os.kill(them.pid, signal.SIGWINCH)
        out, err = p.communicate(timeout=120)
    finally:
        them.leave()
    sent_once('G2: a scrolled box resized during a lost Enter', rz, text,
              subprocess.CompletedProcess(p.args, p.returncode, out, err), 1)

    # --- the box is not drawn when cx would type: nothing is typed, said so ---
    fake(box_lag_secs=15)
    h = launch('lagging')
    check('the lagging fake says it is idle', until(lambda: session(h), 30) and idle(h))
    r = cx('resume', h, 'never typed')
    out = last_json(r)
    check('no input box: cx resume says nothing typed',
          out.get('sent') is False and out.get('draft_left') is False
          and 'did not show' in (out.get('why') or '') and 'nothing typed' in (out.get('why') or ''),
          r.stdout + r.stderr)
    until(lambda: '\u276f\u00a0' in screen(h), 20)
    time.sleep(2)
    check('no input box: nothing reached the transcript or the box',
          prompts(h) == [] and input_row(h) == '', repr(prompts(h)) + repr(input_row(h)))

    # --- the box cannot be read for a while after cx typed: cx keeps at it (saying so on
    # stderr) and submits once the box shows its text ---
    fake(hide_secs=24)
    g = launch('hidden')
    check('the hiding fake is idle', until(lambda: session(g), 30) and idle(g))
    r = cx('resume', g, 'a prompt the screen hides')
    sent_once('text not seen for 24 s', g, 'a prompt the screen hides', r, 0)
    check('text not seen for 24 s: cx said on stderr that it was still at it',
          'still making sure' in r.stderr, r.stderr)

    # --- a first prompt after --detach on a slow, swallowing TUI on a loaded machine ---
    fake(swallow_ms=900, ready_secs=3, box_lag_secs=2)
    load(1.2)
    slow(1, 3, SLOW_CAPTURE)
    r = cx('claude', '--detach', str(proj), '-n', 'first', '--prompt', MULTI)
    load()
    slow(what=SLOW_CAPTURE)
    out = json.loads(r.stdout.splitlines()[0]) if r.stdout else {}
    c = out.get('id')
    check('detach --prompt: launched and says it prompted', c and out.get('prompted') is True
          and 'error' not in out, r.stdout + r.stderr)
    check('detach --prompt: the first prompt is submitted once', c and until(
        lambda: prompts(c) == [MULTI], 20) and time.sleep(1) is None and prompts(c) == [MULTI],
        repr(c and prompts(c)))

    # --- a hand-off (--replace) from a session, on a loaded machine ---
    fake()
    o = json.loads(cx('shell', '--detach', '-n', 'orch').stdout.splitlines()[0])['id']
    check('the orchestrator shell is up', until(lambda: '$' in screen(o), 20), screen(o))
    said = tmp / 'replace.out'
    load(1.2)
    slow(1, 3, SLOW_CAPTURE)
    tm('send-keys', '-t', session(o)['terminal']['session_id'], '-l',
       f"{CX} claude --detach {proj} -n heir --replace --prompt '{LONG}' > {said} 2>&1; "
       f"echo DONE-$? >> {said}")
    tm('send-keys', '-t', session(o)['terminal']['session_id'], 'Enter')
    until(lambda: said.exists() and 'DONE-' in said.read_text(), 120)
    load()
    slow(what=SLOW_CAPTURE)
    text = said.read_text() if said.exists() else ''
    res = next((json.loads(l) for l in text.splitlines() if l.startswith('{')), {})
    n = res.get('id')
    check('--replace: handed off and says it prompted', res.get('moved') is True
          and res.get('prompted') is True and 'error' not in res, text)
    check('--replace: the first prompt is submitted once, verbatim', n and until(
        lambda: prompts(n) == [LONG], 20), repr(n and prompts(n))[:120])

    # --- a TUI that never takes the Enter: cx gives up, clears only its own text ---
    fake(swallow_ms=10 ** 7)
    e = launch('deaf')
    check('the deaf fake is idle', until(lambda: session(e), 30) and idle(e))
    r = cx('resume', e, MULTI)
    out = last_json(r)
    check('never submitted: cx resume says so, with draft_left false',
          r.returncode == 1 and out.get('sent') is False and out.get('draft_left') is False
          and 'did not submit' in (out.get('why') or '') and 'cleared' in (out.get('why') or ''),
          r.stdout + r.stderr)
    check('never submitted: nothing reached the transcript', prompts(e) == [], repr(prompts(e)))
    check('never submitted: the box is empty again', input_row(e) == '', repr(input_row(e)))
    time.sleep(1.5)
    r = cx('send', e, '--key', 'tab')
    check('so a later send is not blocked by a draft', r.returncode == 0, r.stderr)

    # --- a person's draft is never typed into, even with --force (N5) ---
    tm('send-keys', '-t', session(e)['terminal']['session_id'], '-l', 'their words')
    until(lambda: input_row(e) == 'their words', 10)
    r = cx('send', e, 'forced on', '--force')
    check('a person\'s draft, --force: refused, nothing typed',
          r.returncode != 0 and 'draft' in r.stderr and 'nothing typed' in r.stderr, r.stderr)
    time.sleep(1)
    check('a person\'s draft, --force: their words alone, untouched',
          input_row(e) == 'their words' and prompts(e) == [], repr(input_row(e)))

    # --- a person's draft still refuses cx resume ---
    sid = session(a)['terminal']['session_id']
    tm('send-keys', '-t', sid, '-l', 'half a thought')
    check('a person left a draft', until(lambda: input_row(a) == 'half a thought', 10),
          repr(input_row(a)))
    time.sleep(1.5)  # past `cx resume`'s "only just went idle"
    r = cx('resume', a, 'RESUME-ON-DRAFT')
    check('cx resume still refuses a person\'s draft', last_json(r).get('sent') is False
          and 'draft' in (last_json(r).get('why') or ''), r.stdout + r.stderr)
    check('the draft is untouched', input_row(a) == 'half a thought', repr(input_row(a)))
    tm('send-keys', '-t', sid, 'C-u')
    idle(a)

    for sid_ in (a, b, c, e, f, g, h, n, o, tn, st, rz, m1, m2):
        if sid_:
            cx('kill', sid_, '--yes')


try:
    run()
finally:
    if SOCKET.exists():
        tm('kill-server')
    shutil.rmtree(tmp, ignore_errors=True)

print(f'{len(failures)} failed' if failures else 'all passed')
sys.exit(1 if failures else 0)
