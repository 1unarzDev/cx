#!/usr/bin/env python3
"""Launch keys: `cx` started in a folder, then `c` (2 keys) starts Claude there; cx
opens on this device's screen (v0.6.0), where c / x / a / o / s and C / X / A / O ask
where first (the folder cx was started in on top, so letter + Enter starts there), each
agent in the mode it was last started in, and `n` opens the New card, whose letters ask
where too (0.8.16); the picker's `H`, a device letter, then c / x / C / X does the
same; Enter on a device with nothing running opens the New card; Files `!` then
c / x / s, or `n` then a letter, starts in the folder Files shows at once. Resuming a Claude
conversation that already runs in cx attaches that session instead of a second one.

usage: tests/isolate.sh python tests/launch_keys_pty.py BINARY

A private HOME inside private namespaces (pty_lib.isolate), with stand-in `claude`,
`codex`, `agy` and `opencode` on PATH that answer `--version` and otherwise record their
argv, working folder (and opencode's inline config), then wait. (isolate.sh covers any
real agy/opencode on the caller's PATH, so only these can run.) Viewers run on a 120x40 PTY started in HOME/src/robot-arm; each
launch attaches, and Ctrl+\\ detaches back to the device's screen.
  1. Esc (the first-run welcome), Enter (nothing runs yet): the New card; Left / Right
     keep it open; `x`: where (Enter, the top row), then codex's mode (never started:
     once), Down, Enter: codex in YOLO, in the folder cx was started in.
  2. A new viewer: `c` Enter: claude (default) there, attached; the launch row names
     no folder. `s` Enter: a shell there. `n` `c` Enter: the card, where, then claude
     (no mode dialog).
  3. Bare `x` / `X` / `C`: codex YOLO (remembered), codex resume --last YOLO, claude
     --continue, all there. `H t x` / `H t C` through the picker: the same folder.
  4. Bare `a` / `A` / `o` / `O`: agy full screen (its per-run settings), agy -c,
     opencode --standalone with its inline `{"mouse":true}`, opencode -c; `H t A`,
     `H t o` through the picker.
  5. `f` (Files opens where cx was started), `h`, then `!` `c` and `!` `a`: claude and
     agy in ~/src; Files `n` `c` and `n` `C`: claude and claude --continue, 2 keys each.
  6. Viewer B, open since before the YOLO choice, closes after this one; a new viewer
     still remembers codex's YOLO (`x`): the mode is merged state, not B's snapshot.
  7. The stand-in claude now writes Claude's own records (its session file and the
     conversation's transcript): `c` starts one, then `C` (its latest conversation in
     that folder is that one) attaches it: no new argv, no new tmux session.
"""
import json, pathlib, subprocess, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import pty_lib  # noqa: E402

pty_lib.isolate()
import perf_harness as ph  # noqa: E402

COLS, ROWS = 120, 40
LEFT, RIGHT, DOWN = b'\x1b[D', b'\x1b[C', b'\x1b[B'
STANDIN = '''#!/bin/sh
if [ "$1" = --version ]; then echo "9.9.9 (stand-in)"; exit 0; fi
[ "$1" = --help ] && exit 0
line="{name} $*${{OPENCODE_CLI_CONFIG_CONTENT:+ [cfg=$OPENCODE_CLI_CONFIG_CONTENT]}}"
echo "${{line% }} @ $(pwd -P)" >> {log}
echo "STANDIN {name} $*"
if [ "{name}" = claude ] && [ -e "$HOME/.records" ]; then
  # Claude's own records (as session_titles reads them), for this process.
  sid=$(cat /proc/sys/kernel/random/uuid)
  start=$(cut -d' ' -f22 /proc/$$/stat)
  mkdir -p "$HOME/.claude/sessions"
  printf '{{"pid":%s,"procStart":"%s","sessionId":"%s","cwd":"%s","status":"idle"}}' \
    $$ "$start" "$sid" "$(pwd -P)" > "$HOME/.claude/sessions/$$.json"
  project="$HOME/.claude/projects/$(pwd -P | sed 's/[^A-Za-z0-9]/-/g')"
  mkdir -p "$project"
  echo '{{"type":"user"}}' > "$project/$sid.jsonl"
  sleep 600
  exit 0
fi
exec sleep 600
'''
YOLO = {'codex': '--dangerously-bypass-approvals-and-sandbox', 'claude': '--dangerously-skip-permissions'}


def main():
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    env = ph.Env(binary)
    viewer = other = None
    try:
        bin_dir = env.root / 'bin'
        bin_dir.mkdir()
        log = env.root / 'argv.log'
        for name in ('claude', 'codex', 'agy', 'opencode'):
            (bin_dir / name).write_text(STANDIN.format(name=name, log=log))
            (bin_dir / name).chmod(0o700)
        env.env['PATH'] = f"{bin_dir}:{env.env['PATH']}"
        env.env['CX_REDUCED_MOTION'] = '1'
        # (Claude's records live in this HOME's ~/.claude, never the caller's.)
        env.env.pop('CLAUDE_CONFIG_DIR', None)
        here = env.root / 'src/robot-arm'
        here.mkdir(parents=True)
        here, home = here.resolve(), env.root.resolve()
        local = dict(id='local', name='thistledown', target=None, account='fx', host='thistledown',
                     status='unknown', observed_at=0)
        (env.state / 'devices.json').write_text(json.dumps([local]))
        sock = str(env.state / 'managed.sock')

        def start():
            v = pty_lib.Pty([binary], env.env, here, COLS, ROWS)
            wait(v, lambda: 'cx ›' in text(v), 'viewer never drew')
            return v

        def text(v):
            return '\n'.join(v.screen.display)

        def wait(v, until, what, limit=12.0):
            end = time.monotonic() + limit
            while not until():
                assert time.monotonic() < end, f'{what}:\n{text(v)}'
                assert v.proc.poll() is None, f'viewer exited {v.proc.returncode}:\n{text(v)}'
                v.read(.03)
                while other and other is not v and other.read(0):
                    pass  # The idle viewer's output is drained so it never blocks.
            v.read(.05)

        def clients():
            # (Not the helper's parked control-mode client.)
            out = subprocess.run(['tmux', '-S', sock, 'list-clients', '-F', '#{client_control_mode}'],
                                 env=env.env, capture_output=True, text=True)
            return [c for c in out.stdout.split() if c != '1']

        def tmux_sessions():
            out = subprocess.run(['tmux', '-S', sock, 'list-sessions', '-F', '#{session_name}'],
                                 env=env.env, capture_output=True, text=True)
            return out.stdout.split()

        def attach_only(v, keys, what):
            """Press `keys`, wait for an attached client, detach: nothing new may start."""
            before, names = len(launches()), tmux_sessions()
            for k in keys:
                v.write(k)
                v.read(.15)
            wait(v, lambda: clients() or ' in ▏' in text(v), f'{what}: nothing')
            if ' in ▏' in text(v):
                v.write(b'\r')
            wait(v, lambda: clients(), f'{what}: never attached')
            wait(v, lambda: 'STANDIN' in text(v), f'{what}: attached screen')
            v.read(.5)
            assert len(launches()) == before, f'{what}: started {launches()[before:]!r}'
            assert tmux_sessions() == names, f'{what}: a new tmux session {tmux_sessions()} vs {names}'
            v.write(b'\x1c')
            wait(v, lambda: not clients() and 'cx ›' in text(v), f'{what}: detach')
            return f'{b"".join(keys).decode()!r} -> attached the open one'

        def launches():
            return [x.rstrip() for x in log.read_text().splitlines()] if log.exists() else []

        def launch(v, keys, expect, folder=here):
            """Press `keys`, wait for the stand-in's argv and the attached client, detach."""
            expect = f'{expect} @ {folder}'
            before = len(launches())
            for k in keys:
                v.write(k)
                v.read(.15)
            # (An agent's key asks where first, v0.7.0: Enter takes the top row, where
            # the keys used to start.)
            wait(v, lambda: len(launches()) > before or ' in ▏' in text(v), f'{keys!r}: nothing')
            if ' in ▏' in text(v):
                v.write(b'\r')
            wait(v, lambda: len(launches()) > before, f'{keys!r}: no launch')
            got = launches()[before]
            assert got == expect, f'{keys!r}: launched {got!r}, expected {expect!r}'
            wait(v, lambda: clients(), f'{keys!r}: never attached')
            wait(v, lambda: 'STANDIN' in text(v), f'{keys!r}: attached screen')
            v.write(b'\x1c')
            wait(v, lambda: not clients() and 'cx ›' in text(v), f'{keys!r}: detach')
            return f'{b"".join(keys).decode()!r} -> {got.replace(str(home), "~")}'

        other = start()
        viewer = start()
        proof = []
        # 1. Nothing runs yet: Enter on the device's screen opens the full chooser;
        # arrows never close it. (The only device, first run: Esc leaves the welcome.)
        wait(viewer, lambda: 'cx ›' in text(viewer), 'the viewer drew nothing')
        if 'plain ssh' in text(viewer):
            viewer.write(b'\x1b')
        wait(viewer, lambda: 'start' in text(viewer) and 'network' not in viewer.screen.display[0],
             "the device's screen")
        viewer.write(b'\r')
        card = lambda: 'New ·' in text(viewer) and 'Codex' in text(viewer)  # noqa: E731
        wait(viewer, card, 'the New card with codex')
        for k in (LEFT, RIGHT, LEFT):
            viewer.write(k)
            viewer.read(.2)
            assert card(), f'an arrow closed the card:\n{text(viewer)}'
        # (A device's card asks where first; codex was never started here: its mode,
        # once; no picker step.)
        viewer.write(b'x')
        wait(viewer, lambda: ' in ▏' in text(viewer), "the card's x asks where")
        viewer.write(b'\r')
        wait(viewer, lambda: 'YOLO' in text(viewer), 'permissions')
        proof.append(launch(viewer, [DOWN, b'\r'], f"codex {YOLO['codex']}"))
        closed = viewer.close()
        assert closed['clean_exit'], closed
        # 2. `cx` in the folder, then `c`: two keys.
        viewer = start()
        proof.append(launch(viewer, [b'c'], 'claude'))
        wait(viewer, lambda: 'cx ›' in text(viewer) and 'start' in text(viewer), "the device's screen")
        assert 'here ~/src/robot-arm' not in text(viewer), f'the launch row names a folder:\n{text(viewer)}'
        # `s`: where, then a shell there (no argv log: a new tmux session, attached).
        names = tmux_sessions()
        viewer.write(b's')
        wait(viewer, lambda: 'shell in ▏' in text(viewer), "'s' asks where")
        viewer.write(b'\r')
        wait(viewer, lambda: clients() and len(tmux_sessions()) > len(names), "'s': no shell attached")
        viewer.write(b'\x1c')
        wait(viewer, lambda: not clients() and 'cx ›' in text(viewer), "'s': detach")
        proof.append("'s' -> a shell")
        # `n`: the New card; its `c` asks where, then claude starts in its last mode.
        viewer.write(b'n')
        wait(viewer, lambda: 'New ·' in text(viewer), "'n': the New card")
        proof.append(launch(viewer, [b'c'], 'claude'))
        # 3. The bare keys, and the picker's letter's, in the last mode, in that folder.
        proof.append(launch(viewer, [b'x'], f"codex {YOLO['codex']}"))
        proof.append(launch(viewer, [b'X'], f"codex resume --last {YOLO['codex']}"))
        proof.append(launch(viewer, [b'C'], 'claude --continue'))
        proof.append(launch(viewer, [b'H', b't', b'x'], f"codex {YOLO['codex']}"))
        proof.append(launch(viewer, [b'H', b't', b'C'], 'claude --continue'))
        # 4. Antigravity and opencode, the same keys' grammar.
        agy = 'agy --settings {"altScreenMode":"always"}'
        oc = 'opencode --standalone'
        cfg = ' [cfg={"mouse":true}]'
        proof.append(launch(viewer, [b'a'], agy))
        proof.append(launch(viewer, [b'A'], f'{agy} -c'))
        proof.append(launch(viewer, [b'o'], oc + cfg))
        proof.append(launch(viewer, [b'O'], f'{oc} -c{cfg}'))
        proof.append(launch(viewer, [b'H', b't', b'A'], f'{agy} -c'))
        proof.append(launch(viewer, [b'H', b't', b'o'], oc + cfg))
        # 5. Files' folder: `!` then c, and `!` then a.
        viewer.write(b'f')
        wait(viewer, lambda: 'NOR' in text(viewer), 'files')  # yazi's mode pill
        # (Files opens in the folder cx was started in; one up is another folder.)
        viewer.write(b'h')
        wait(viewer, lambda: 'robot-arm' in text(viewer) and '~/src' in viewer.screen.display[0]
             + viewer.screen.display[1], 'files one folder up')
        viewer.write(b'!')
        wait(viewer, lambda: 'New claude here' in text(viewer), 'the ! panel')
        proof.append(launch(viewer, [b'c'], 'claude', folder=here.parent))
        # (A detach returns to the device; Files reopens in the folder it last showed.)
        viewer.write(b'f')
        wait(viewer, lambda: 'NOR' in text(viewer), 'files again')
        head = viewer.screen.display[0] + viewer.screen.display[1]
        shown = here if '~/src/robot-arm' in head else here.parent
        viewer.write(b'!')
        wait(viewer, lambda: 'New agy here' in text(viewer), 'the ! panel lists agy')
        proof.append(launch(viewer, [b'a'], agy, folder=shown))
        # Files `n` then a letter: 2 keys, no dialog; its capital resumes.
        for keys, argv in (([b'n', b'c'], 'claude'), ([b'n', b'C'], 'claude --continue')):
            viewer.write(b'f')
            wait(viewer, lambda: 'NOR' in text(viewer), 'files for n')
            head = viewer.screen.display[0] + viewer.screen.display[1]
            shown = here if '~/src/robot-arm' in head else here.parent
            proof.append(launch(viewer, keys, argv, folder=shown))
        # 6. The mode survives another viewer closing last, and a new viewer.
        for v in (viewer, other):
            closed = v.close()
            assert closed['clean_exit'], closed
        other = None
        viewer = start()
        proof.append(launch(viewer, [b'x'], f"codex {YOLO['codex']}"))
        # 7. A conversation already open in cx: its resume attaches it.
        (env.root / '.records').touch()
        proof.append(launch(viewer, [b'c'], 'claude'))
        proof.append(attach_only(viewer, [b'C'], "'C' on an open conversation"))
        print('PASS launch_keys_pty: ' + '; '.join(proof))
    finally:
        for v in (viewer, other):
            if v:
                v.close()
        result = env.cleanup()
        if result['remaining'] or result['orphans_ours_stray']:
            raise AssertionError(f'cleanup: {result}')


if __name__ == '__main__':
    main()
