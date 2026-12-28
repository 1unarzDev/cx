# Release notes

Each stable release describes user-visible changes here before tagging. GitHub release descriptions are generated from the matching version section; missing notes block publication. Unreleased work is not included in published descriptions.

## Unreleased

### Fixes
- **A device can no longer take another one's place on your list by what it says about itself.** cx knows a device by the machine id and account it reports, so one that reported those of your laptop got the laptop's entry, and `cx add --one-way` then took the laptop's own keys off your other core devices. Now an entry moves to another address only when every SSH host key kept for the new address, by cx or in your `known_hosts`, is one kept for the old. Otherwise your entry stays as it is and `cx add` names it and its address. A device that reports the same machine id is not added, and `cx add` says to remove the old entry first if it is that device. One that only has the same host name and account, as two robots of one kind do, is added beside it by a name of its own, such as `laptop-2`. You need that too for a device that has no host key kept at one of the two addresses, and where your SSH config sets `StrictHostKeyChecking no`.
- **`cx add --one-way` leaves a core device alone when it meets it at a new address.** A robot can pass your login on to one of your own devices. When an entry does move, `cx add` names the old address and the new one, and the command that puts it back in case a robot passed your login on. It no longer says there to add the device again with `--one-way`, which would have made your own device one-way.
- **A second device at an address that is on your list already is refused**, instead of being mixed up with the first. A device set up anew at its old address keeps its entry when its host name and account are the same.
- **Two devices no longer get the same name.** A second one gets a number, and `cx add` says so. Where your list has two of one name already, a command with that name is refused and lists their addresses, instead of acting on the first: `cx device remove` could remove the wrong one. Add either again to give it a name of its own.
- **`cx add` takes only plain account names, host names and machine ids from a device**: letters, digits, `.`, `_` and `-`. They end up in SSH commands and files. So accounts such as `DOM\user` or `user@realm` can't be added any more, nor added again; devices you already have with one stay on the list.
- Accounts with a dot, such as `first.last`, get cx's keys too.

## v0.8.41

### Features
- **`cx add --one-way` for robots and shared machines.** You log in to the device, and it never gets a key to yours: it is one-way from the start, also while another cx is open, and adding it again keeps it so. On a device that was core it takes back the keys cx installed for it, here and on your other core devices. In cx, press Tab in the **Add by SSH address** prompt. `cx add` now says which way a device was added.

### Fixes
- **`cx add` works on a plain Ubuntu machine**, where `~/.local` is often writable by your group. cx removes that permission from its own directories there and says so, instead of stopping.
- **`cx add` says why it failed**, with the path and the fix, or what `ssh` said, not `Broken pipe`. An update cx sends to a device does too.
- **`cx add` names the devices that are not connected yet and why**, or says that another cx process is at it, instead of `core setup is pending`.
- **Devices no longer get addresses of each other that work only at home.** When your SSH config picks `NAME.local` or a private address at home, core sync gave that to your other devices, and they lost the device once away. They now get the mesh address (WARP, Tailscale) when there is one, and entries core sync wrote before are corrected at the next sync. All devices need this version for that.
- A device with this one's host name and account is added beside it.

## v0.8.40

### Features
- **After `cx clear --self`, the new conversation reads what came in after the handoff was written.** cx used to name a byte in the old conversation's log and leave the new one to dig it out, which mostly gave it a cut mass of raw lines. Now cx writes what came in to a file of its own, as text: your messages and answers whole with their time (an answer with its question), helpers' reports and other sessions' messages shortened, with where the rest is, and text a hook showed the agent (an answer you gave on a review page, say). What arrives while `/clear` is being typed is in it too. The prompt has the new conversation read that file after the handoff. Text sent through cx (`cx send`) stands there as that, not as yours. The file is on the session's device beside the pane's saved history, readable by you alone, and goes after a week; nothing is filtered out of it, so a password you typed stands in it. The handoff is left as it is, since handoffs can land in git.

### Changes
- A handoff without readable text (a file of zero bytes after a power cut) is refused, not cleared away for. `cx clear --self --status` names what came in by kind (a prompt, a subagent's report), without its words.
- **The prompt after a clear says how to start.** It tells Claude to open the handoff with the Read tool and read to its end, says how many helpers still run (only when some do), and calls the old conversation something to search, not to read through. The first prompt of `--handoff` launches says the same about reading, and `--replace` names the old conversation. A prompt of your own (`--prompt`) stays as it was.

### Fixes
- **`cx send NAME` reaches a session by the name it has now, or had before.** Claude and its hooks rename a session as it works, and cx knew only the name it started with. Which sessions you may send to is unchanged; a refusal now gives the id and the current name. Earlier names are known for Claude sessions of this device.
- **`cx claude --replace` keeps a name a Claude Code hook gave the session**, as it does one you gave it. A name that was set in Claude (by a hook, or `/rename`) goes on following Claude's own after the hand-off, so the hook or you can still change it there; one given in cx stays fixed. cx shows the name itself while Claude Code adds two words to it, which it does as long as the session before still runs.

## v0.8.39

### Fixes
- **A prompt or `/clear` no longer sits in the input box while you look at that session.** cx presses Enter only when nobody is typing, and tmux counts a moving mouse as input, so watching the session held the Enter back for up to a minute. When the box stays as cx left it and the agent keeps drawing, cx now takes that input for the mouse and submits.
- When cx can't submit a prompt, it says what held Enter back and for how long.
- **`cx wait` says `gone` (exit 3) for a session that closes just as cx reads it**, not `invalid tmux inventory metadata`.

## v0.8.38

### Fixes
- **`cx clear --self` no longer refuses over one failed read of the session's log.** On a loaded machine it said `cannot read this session's own log` and started nothing, though the next try worked. cx now keeps trying for 20 seconds, and if it still can't, it says why.

## v0.8.37

### Fixes
- **`cx clear` works again on a Claude whose subagents are still running.** Newer Claude Code versions often don't draw `Waiting for N background agents`, or draw `✔ Update installed · Restart to update` under it, and cx took such a session for one at work: `cx clear --self` gave up after 30 minutes and `cx clear` refused. cx now goes by the input box, the status line and the session's own log. `cx compact` too. A report that starts no turn (`Agent … is working again`) no longer holds it back either.
- **`cx clear --self` no longer stalls on a busy disk.** It waited for the disk between its last look at the keyboard and typing `/clear`, long enough to run into what you were typing.
- **`cx clear --self` tries again when your typing met its `/clear`.** The command went into your message, and the request then failed. cx now sees that it was lost, waits until you are done, and types it again.

### Changes
- `cx clear --self` waits 30 seconds, not 2 minutes, after your last message was answered. Typing and drafts are still waited for.
- The cx-orchestrate skill says how to run one command on another device without leaving an idle shell there.

## v0.8.36

Restart a device and get its sessions back: all of them, some, or none. This public release also includes v0.8.35.

### Features
- **Sessions a restart ended can be restored.** Open cx after the restart and a list shows what was running on each device: Enter restores one, `a` all, `x` dismisses one, `X` all, `u` undoes a dismissal, Esc leaves them for later (`Z` brings the list back). Nothing starts by itself. A Claude or Codex session resumes its exact conversation and waits for you: cx types nothing into it, and the list says which ones were working. A shell opens in its folder under its old scrollback, and names the command it was running without running it again. Sessions keep their ids, names and pins, so `cx send` and answers from outside still reach them.
- **`cx restore`** does the same from a terminal (`--all`, `--dismiss`, `--undo`, `-d DEVICE`). Dismissed sessions can be brought back for 30 days.
- **`cx restore --prepare`** before a restart asks every agent at work to reach a checkpoint and stop, waits, saves, and says when the device is ready to restart, naming what else the restart ends (background commands, what shells run). `--cancel` lets them go on if you change your mind.

### Fixes
- **`cx` shows itself as soon as you press Enter.** It used to ask the terminal two questions and read its files with the shell's screen still up: a terminal that answered late held it for up to 2 s, a busy disk for longer. Now its name is there first, both questions go in one round trip of at most 100 ms, and the files are read together. Entering a session and quitting no longer wait 2 s on such a terminal either.
- On tmux 3.4 (Ubuntu 24.04), an agent stopped soon after it started could leave `no such window` over the next session you attached to.
- An agent that ended but that tmux had not collected yet no longer counts as running, which refused to resume or restore its conversation.

### Changes
- cx saves what a restore needs every 30 s, in a small process under its tmux server. A power cut loses at most that much of a shell's scrollback.

### Known
- An agent cx started inside a container comes back on its own list of past conversations: cx can't tell which one it ran.
- Split panes come back as one.

## v0.8.35

An answer sent to an idle Claude session goes in while you watch, and while its subagents run.

### Fixes
- **`cx resume` no longer takes looking for typing.** Switching to the session's terminal, clicking or moving the mouse there read as "someone typed", and the text was refused, so answers sent from outside (such as the review board's) sat undelivered exactly when you went to look. With an empty input box cx now waits until you are still for 5 s, then types. Text in the box still holds it back.
- **`cx resume` reaches a Claude that only waits on background subagents.** Its turn is over but it reports itself busy, so it was refused until every subagent ended. cx now checks the session's screen and log, as `cx clear` does.
- `cx resume` checks the session again right before it types, in case someone started a turn while it waited.

### Features
- `cx resume ID --check` types nothing and says whether the text would go in now.

## v0.8.34

Pinning a session or changing how agents start no longer holds up typing while the disk is busy. This public release also includes v0.8.33.

### Fixes
- **`--replace` hands over at once, even with background work running** (v0.8.33). The old session stays until its shells, tasks and subagents are done, and `cx exit` refuses while they run unless given `--force`.
- **Pins, launch modes and Claude accounts are saved by another thread.** 0.8.31 stopped the pins file from being rewritten on every listing, but a change you made was still written on the thread that reads keys, and under heavy disk load that took seconds. The change now shows at once and is saved behind it; quitting waits until it is on disk. If it can't be saved while cx is open, a notice says so.
- A pin change no longer fails with `pins busy; retry` when another cx is saving pins at that moment.
- A listing from a device that keeps pins no longer writes to the disk when no pin changed.

## v0.8.33

A session with background work running can hand over at once, and stays until that work is done.

### Fixes
- **`--replace` no longer waits for background work.** It used to refuse while the old session's Claude showed background shells, tasks or subagents, because they end with its process; with a long render running, a session could not hand over at all. It now hands over at once: the viewers and the work move to the successor, and the old session runs on with what it started. The JSON line names that work (`"background"`), and with `--handoff` the successor's first prompt says not to redo it. A draft, a question, a `/btw` side chat or an overlay still holds it back.

### Changes
- **`cx exit` refuses while its Claude's background work runs** (shells, monitors, tasks, subagents), and names it. It also refuses when it cannot tell, because the screen cannot be read or a dialog covers it. `cx exit --force` ends the session anyway. Codex sessions and shells are not checked.
- `cx move` refuses a Claude worker whose screen shows background work when the move starts.

## v0.8.32

A session asked to cycle itself (`cx clear --self`) still cycles when a permission prompt or question holds it past the wait. This is the first public release since v0.8.8; CHANGELOG.md describes each version in between.

### Features (since v0.8.8)
- **Agents orchestrating agents.** Start workers with a model and effort (`cx claude --detach -m … -e …`, `-n NAME`), then `cx send`, `cx read` (from the agent's own log), `cx wait` on several or `--all`, `cx kill` by id on any device, `cx move` to another device and `cx sync` folders there. Input never types over a person's draft, and a prompt cx types is submitted or cx says it was not.
- **Sessions that hand over and cycle themselves.** `cx handoff`, `--replace` and `cx exit` pass a session's place to a fresh one, and everyone watching follows. `cx clear --self` and `cx compact` rotate an orchestrator's context in place at a safe point, even while its subagents run.
- **Questions answered from elsewhere** (`cx question`, `cx answer`), and `cx resume` for a watchdog to nudge a stalled Claude.
- **Session history:** `cx history` and a History panel search past conversations, and `--resume-id` reopens the exact one.
- **The hub:** one card to start work, a folder step wherever a screen has no folder, pins every viewer shares, LINKS that fit small screens and change form smoothly, one quiet palette, and Files' send-to.
- **Claude logins per hand-off** (`--account`), with no folder-trust question to answer by hand.
- The bundled `cx-orchestrate` skill teaches an agent all of the above.

### Fixes
- **`cx clear --self` waits through an open dialog instead of giving up.** A subagent's permission prompt (such as Claude's dangerous-rm check, which asks even with permissions bypassed) or a question keeps the session waiting until a person answers it. The self-clear waiter used to give up at its 30 min bound, typing nothing, and the session never cycled. Past the bound it now waits on while the dialog is open, up to 12 h from the request (assumed), and once the dialog is answered gives the turn its bound again (at least twice the person-quiet time) to end and settle before clearing. Anything else in the way still ends the wait at the bound.
- **Prompts of several lines reach Claude and Codex on tmux 3.4 too** (Ubuntu 24.04's). That tmux can't say whether a program takes a paste, and cx then refused the prompt.
- **A command panel shows the exit code on tmux 3.4 too.** That tmux can miss that a command ended, and the panel then said only `done`.

## v0.8.31

Keys answer at once after cx opens, even while the disk is busy, and the busy indicator is easier to see.

### Fixes
- **cx no longer freezes for seconds after it opens on a busy disk.** Every session listing from a device that keeps pinned sessions rewrote the pins file and waited for the disk to confirm it (fsync) on the thread that reads keys. On an idle disk that takes milliseconds; under heavy disk load it waited 0.4–47 s, and keys did nothing meanwhile. Pins no longer record how long a session has been idle (which changed on every listing), and a listing that changes no pin writes nothing, including on a pins file an older cx wrote.
- The other disk waits found on that thread under the same load are gone too: the startup sweep of old password-prompt folders in the temp folder (and making cx's own), the sweep of stale restart files, and a 22 s wait behind another thread saving the address book. Reads of cx's state files no longer update the file's access time, which also waited on the disk. In 57 launches, 14 of them at 60–98% IO pressure, every key answered in under 25 ms.

### Changes
- The busy indicator in the bottom-right corner, and on the reconnect card, is now three braille dots chasing round the cell (`⠇⠋⠙⠸⢰⣠⣄⡆`) instead of a single dot.

## v0.8.30

`cx compact` works on a busy orchestrator and says how the compact ended.

### Fixes
- The `agent_question` regression fixture no longer runs past the runner's 600 s: its fake Claude now logs each submitted prompt, as Claude does.
- **`cx compact` works on an orchestrator whose subagents are running.** Like `cx clear`, it now takes a Claude whose turn is over while background subagents run (the `✻ Waiting for N background agent(s) to finish` row right over its input box, and its log showing the turn ended) as idle, and checks the same safe point (no draft, question, `/btw` side chat or overlay; a draft is waited out, never typed over). The wait ends once Claude's log shows the compact finished and its input box is back, with `"state":"background"`, instead of waiting for the subagents and timing out. The subagents keep running; `cx sessions` and `cx wait` still show it at work.
- **`cx compact` says how the compact ended, promptly.** For a Claude, cx now reads the end of the compact from Claude's own log and screen instead of its busy/idle report: done (the summary is in the log), `"state":"failed"` when Claude took `/compact` but wrote no summary (such as too few messages to compact), or `"state":"interrupted"` when the input box came back with nothing logged (an Esc during `Compacting conversation…`, which puts `/compact` back in the box). A compact counts as done as soon as its summary is logged, even when a subagent's report starts a turn right after it (an idle agent then gets at most 5 s to report itself settled, assumed, and otherwise says `"state":"compacted"`). It counts as interrupted only when its work is gone from the screen (the `Compacting conversation…` spinner row and `esc to interrupt` both gone, and `/compact` put back in the box or the box back for a few seconds), so a working compact in a narrow pane is not taken for one, nor is a log that cannot be read (that wait ends in a timeout saying so); the message says that `/compact` put back in the box blocks the next `cx send`, `clear` or `compact` until it is cleared or sent. Failed and interrupted exit 1 at once; before, they were reported as done, or waited out the whole timeout.
- `cx clear` and `cx compact` check again, right before the first key, that the turn is still over: a person who submits their draft while cx waits for it, a report that starts a turn, or a question that opens means nothing is typed (the command says which state it found), rather than the command going into a working turn.

## v0.8.29

A self-clear never loses the handoff's text or a person's draft, and the hub never selects a session it doesn't show.

### Fixes
- **The hub never selects a session it doesn't show.** With a device's outside terminals folded away, opening the hub could leave one of them selected, so peek showed one session while `⌫ ⌫` stopped the hidden one. Peek, stop, attach and rename on the hub now read one selection, by id, from the sessions the hub lists.
- **The note a self-clear adds to the handoff goes in only once the clear begins, and safely.** The waiter now records that `/clear` is being typed before it adds its section to the handoff, so a `--cancel` in between no longer leaves a section saying the conversation went on; if the waiter ends before `/clear` went in (a cancel, a failure, no safe point in time), it takes its section back out, keeping whatever the agent wrote meanwhile. The handoff is rewritten through a temporary file renamed over it (its mode kept, a symlink followed), so a full disk leaves the handoff whole; the waiter then ends failed and types nothing.
- The waiter takes its section out of the handoff only when `/clear` surely did not go in (when it may have, on a slow machine, the section stays), and only the section it wrote itself, putting back an earlier cycle's section it replaced. The temporary file gets the handoff's mode before it is renamed over it, and if someone writes the handoff while cx edits it, cx redoes its edit on their text rather than overwriting it. The handoff's folder must be writable (cx says so if it is not).
- A person's draft in the new conversation after another session's message is now waited out; only text cx actually typed makes such a message stop the handoff prompt.
- A start marker the agent itself wrote, unclosed, before the waiter's section no longer makes the waiter delete the agent's text between them when it replaces its section.
- A message from another session (`(from …)`) that reaches the new conversation in the seconds between `/clear` and the handoff prompt, with nothing of cx's typed yet, is now waited out like a report and the prompt typed once; before, the waiter gave up and typed nothing. A person's prompt there still means the prompt is not typed.
- The background-wait state is also recognised with Claude's todo list under the spinner row (`⎿  ☐ first`, then `☐`, `☒` or `◼` rows; from the list's drawing, not seen live in this state). List rows with no `⎿` row over them, or a message between, are still not that state.
- The docs and help now say the 2 min hold after a person's prompt is "until no person has written for 2 min after the reply": reports and other sessions' messages do not restart it.

## v0.8.28

A self-clear reaches its clear on a busy orchestrator.

### Fixes
- **A self-clear no longer gives up on every event.** On a busy orchestrator a background report, a message or the user typing came after almost every `cx clear --self`, and each made the waiter give up, so it never cycled. Now what is logged after the request (a person's prompt, an answer, another session's message, a background task's or subagent's report) is carried over: the waiter waits until the turn it started is over and the log has been quiet for 5 s (assumed), then clears; the record lists each one ("carried over: …"). Right before `/clear`, the waiter adds a short section to the handoff file (between `<!-- cx self-clear … -->` markers, replaced rather than repeated) naming the old transcript and the byte to read it from (with a `tail -c` command) and what came there, so the new conversation learns it whatever prompt follows, a `/goal` line too; if the handoff cannot be written, nothing is cleared and the record says why. The default prompt says the same. After a person's prompt or answer, the clear waits until no person has written for 2 min (assumed) after the reply (reports and other sessions' messages need only the 5 s quiet), since the reply may ask them something. A draft is still waited out, never typed over; something logged right before the first key of `/clear` still stops that attempt, and the waiter tries again after that turn. It still gives up only after 30 min without a safe point, a change of the session's process, agent or conversation, or `--cancel`.
- With subagents running across the clear, a report that starts a turn in the new conversation before the handoff prompt goes in is waited out; the prompt is then typed once.
- **A turn that waits on background subagents counts as over for a clear.** Claude says it is busy while its subagents run, even with its turn over, so the self-clear waiter waited its 30 min and gave up. `cx clear --self` and `cx clear ID` now take such a Claude as idle when its screen shows the spinner row `✻ Waiting for N background agent(s) to finish` right over the input box (only blank rows, `⎿` rows Claude draws under its spinner such as a tip, and the `◎ /goal active` row between, and no `esc to interrupt` under it) and its own log shows the turn ended (its last word said, no tool call awaiting a result). The subagents keep running and report to the new conversation. `cx sessions` and `cx wait` still show it running, and `--replace` still refuses while they run.
- `cx clear --self --cancel` while `/clear` is being typed is now recorded (it was dropped), so a `/clear` that then did not go in ends cancelled.
- A handoff prompt (or `/clear`) whose submission cx could not confirm on a slow machine is no longer typed a second time: before trying again, cx looks in Claude's log (the prompt there means it went in; anything else there means it is not typed again) and for the new conversation. Slash commands such as `/goal …` and `/clear` are now found in Claude's log too.

### Features
- **`--prompt TEXT` for `cx clear` and `cx clear --self`:** typed after the clear instead of the prompt to read the handoff, for goal runs (`--prompt "/goal Continue from the handoff at FILE. COND"`). A text that starts with `/` is typed exactly as given; otherwise the old transcript's path is added as for the handoff prompt. The handoff must still exist and hold something. A `/goal` set before a `/clear` does not survive it (seen live with Claude Code 2.1.353), so a goal run retypes it this way.

### Known
- The background-wait state is recognised from Claude Code 2.1.353's screen as seen live; another wording (Claude's strings also hold `Waiting for background work to finish`, not seen in this state) is not taken as it, so such a turn is waited on until its 30 min.
- After a `/clear` while subagents run, Claude still says busy and draws no spinner row; cx then takes it as ready when its status line shows no `esc to interrupt` and the new conversation's log shows no turn at work.

## v0.8.27

An orchestrator cycles its own context in place, and every cycle waits for a safe point.

### Features
- **`cx clear --self --handoff FILE`: an orchestrator cycles its own context in place.** Run as its last action (or `cx clear` with its own session id), it returns one JSON line at once and a detached waiter does the rest once the turn is over: it saves the pane's whole history to a file under cx's state directory (`pane-history/<session>/`, its path in the JSON; a `/clear` wipes tmux's history too), types `/clear`, confirms the new conversation and has it read the handoff, submitted once. The pane, its process, the user's viewers and the orchestrator's workers stay as they were, and background tasks and subagents keep running and report to the new conversation, so nothing the user was looking at or typing is lost the way a `--replace` loses it. It clears only the conversation that asked: if a person's prompt, an answer to a question, another session's message, or a background task's or subagent's report reaches it after the request (by Claude's own log), the handoff does not hold that, so nothing is cleared and the record says why (the agent is awake again, can update the handoff and ask again); this is checked again right before the first key of `/clear`, after any wait for someone at the keyboard; the same if the pane's agent, process or conversation changes (a quit, another `claude`, a `/resume`). `cx clear --self --status` (or `cx clear ID --status`) prints the record, `cx clear --self --cancel` withdraws a waiting one; once `/clear` is being typed the record says `clearing` and a cancel says it is too late. The handoff prompt also names the old conversation's transcript, and a draft that shows as it goes in is waited out (within its 10 min). Each cycle is recorded per session, old and new conversation with the saved history and the old conversation's transcript, oldest first (`clear-chain.json`; a history dropped from the chain is deleted), for a History view to show a pane's conversations in order later.
- **One safe-point check before any context cycle.** `cx clear`, the self-clear waiter and `--replace` type or move nothing unless the agent's turn is over and settled (for `--replace`, whose caller is that turn, this is not asked), no draft is in Claude's input box (Claude's box is the evidence of typing: a click, a wheel or focus is not typing, as for prompts since 0.8.25; for other agents, nobody typed in the last few seconds), the pane is not scrolled back, no question dialog and no `/btw` side chat is open, and Claude's input box shows at all (an overlay cx does not recognise counts as unsafe). `--replace` also refuses while Claude's status line shows background shells, tasks or agents, which would end with the old process; a `/clear` keeps them. The side chat and the background counts are read only where Claude draws them (the panel in place of the box, the status line under it, the spinner row over it), never from the transcript. `cx clear` and `--replace` refuse with the reason, after waiting up to 30 s for a draft or a scroll to clear; the waiter waits.
- The cx-orchestrate skill now says to cycle your own context with `cx clear --self`, and to use `--replace` only to move to another device or change model, account or folder.

### Fixes
- **After a stop, the next session stays highlighted.** Stopping a session (`⌫ ⌫`) sometimes left nothing selected: when a listing arrived during the stopped tile's short fade, the selection was cleared instead of moving on. It also happened when the neighbour was hidden by a filter, when the stopped row was in OUTSIDE CX, from the hub with peek on, and for a device's last tile while outside terminals remained. The selection now moves to the next visible session in the order the view draws (else the one before, else the first OUTSIDE CX row). A session that ends by itself, outside the UI, still clears the selection with a note.

### Known
- The self-clear waiter gives up after 30 min without a safe point (assumed bound), typing nothing; its record says why. After the clear, the handoff prompt waits up to 10 min (assumed) for a person at the keyboard, then is recorded as not typed with the command to send it.
- The `/btw` side chat, the question dialog and the background counts are recognised from Claude Code 2.1.353's screen as seen live; other versions may draw them differently. An unrecognised overlay that hides the input box is still unsafe, but a side chat drawn beside a visible box is caught only by its hint in the status line, and a status line of another shape (or a custom one) shows no background work to cx, so `--replace` would go ahead; a custom status line that shows such counts can refuse it wrongly.
- A person's prompt sent in the moment between the waiter's last check and its first key of `/clear` (well under a second) is not seen; `/clear` would then queue behind it.
- Saved histories of sessions that ended stay in `pane-history/` until removed by hand.
- Claude Code 2.1.353 draws in tmux's alternate screen, which keeps no scrollback, so the saved history holds its last screen only (seen live). The chain also names the old conversation's own transcript, which Claude keeps after a `/clear`: that is the whole conversation.
- Keys typed through cx's own interactive view are still not seen by the typing checks (see v0.8.25).
- No reader UI for the saved histories and the conversation chain yet.

## v0.8.26

A `--replace` successor keeps the name you gave the session in Claude.

### Fixes
- **A `--replace` successor keeps the name the session was given in Claude itself.** `cx claude --detach DIR --handoff F --replace` without `-n` kept only a name given in cx (`-n`, a rename in cx). A name given in Claude (`claude --name`, `/rename`, which Claude records as chosen by the user) was dropped, so the successor got Claude's AI title from its first task, and peers' messages to the old name, and the user looking for it, missed it. The successor now takes that name, as cx's name and Claude's own `--name`. Claude's AI titles are still not carried over.

## v0.8.25

A prompt cx types into Claude is submitted, or cx says it was not.

### Fixes
- **A prompt cx types into Claude is submitted, or cx says it was not.** Since 0.8.21 tmux gets time on a loaded machine, but a TUI that dropped the Enter, or a prompt Claude collapsed into `[Pasted text]`, could still sit in the input box (`--replace` successors that never started) and then block every later send as a draft.
- How it works now (`cx send`, `cx resume`, `--detach --prompt`, `--replace`): cx types only into an input box it reads empty, with tmux's evidence that nobody is typing there (a read that cannot tell is read again; if none can tell within 5 s, nothing is typed). A person's draft is never typed into, even with `--force`. It types the prompt once (never again; a prompt over 4 KiB goes as one paste) and presses Enter while the box holds text and nobody has typed since (a mouse wheel, a click or focus in an attached viewer is not typing: only input that changes the box is), again after at least 2 s with backoff while it shows what it showed at the last Enter (other text there is neither submitted nor cleared). Input that comes before cx's text has settled passes only while the box holds cx's text alone: all of it, or, when tmux shows that nobody's input reached the pane from cx's look at the empty box until cx's text was in, the end of it in a box Claude scrolled, or, for a prompt Claude collapses (a paste, or a single line of over 800 bytes), a single collapsed `[Pasted text #N]` (anything typed after cx's text shows at the box's end). tmux lists who typed in the same command as cx's last keys, right after them, so a key from a terminal attached to tmux that landed in front of cx's text or inside its paste shows there. These typing checks see keys from terminals attached to tmux only: keys typed through cx's own interactive view stamp nothing tmux can list, so they are not seen yet (a known gap). Input before or while cx types, with a box that does not show all of it, cannot be told from keys hidden in it (also when the device's cx is older and does not list who typed), so cx presses no Enter and says there was input there. A resize that re-wraps or re-scrolls the box is no change. A prompt of several lines goes in only as a bracketed paste: into a pane that takes none, cx types nothing and says so (a typed line break is Enter, so its lines would go as separate prompts), and the note `--with` adds to a prompt is on the prompt's own line. The submit is confirmed by Claude's own log gaining the prompt, or else by the box staying empty after an Enter. Nothing is typed or pressed while the pane is in scroll/copy mode (someone scrolled back to read): cx waits up to 30 s for them to leave it, then says so. The whole attempt takes at most about a minute, and cx says on stderr when it is still at it after 10 s.
- If the prompt is not submitted, cx clears its own text (only when nobody typed since and Claude is idle) and reports it. A person's text typed from a terminal attached to tmux is never submitted or cleared (keys typed through cx's own view are not seen yet; see Known). `cx resume` prints `{"sent": false, "why": …, "draft_left": …}`, where `draft_left` is false only when cx saw the box without its text.

### Known
- Mouse, focus or keys while a prompt over 4 KiB is still going in, in parts, leave it unsent with a message saying so.
- Keys typed through cx's own interactive view are not seen by the typing checks (only terminals attached to tmux are); a key typed there in the moment cx types or presses Enter can be submitted with cx's prompt. The next release stamps those keys too.

## v0.8.24

The idle fix from 0.8.23 now takes effect.

### Fixes
- **A Claude session waiting at its prompt while background shell tasks run now really counts as idle.** 0.8.23 mapped Claude's `shell` status to idle, but the reader of Claude's session record still dropped that status first, so such a session kept showing unknown activity and `cx send`/`cx resume` still refused it.

## v0.8.23

Board replies reach Claude sessions that are waiting while background shells run.

### Fixes
- **A Claude session waiting at its prompt while background shell tasks run counts as idle.** Claude reports that state as `shell`, which cx showed as unknown activity, so `cx resume` and `cx send` refused it ("unknown is not idle") and a board reply to it was held.

## v0.8.22

Named workers take input from any of your sessions.

### Features
- **Named workers take input from any of your sessions.** `cx send`, `cx clear` and `cx compact` reach a session started with `--detach -n NAME` from any terminal of the same user on the device that started it, by id or by name, not only from the terminal that started it, so a peer or a successor can drive it. The input checks are unchanged: never the caller's own terminal, never over someone's typing or draft, clear and compact only when idle. Only `-n` at launch makes a worker named (a successor from `--replace` or `cx move` keeps what it replaces had; a name given later does not count). An unnamed worker stays owner-only, as do handoff and move of any worker; workers started before this release count as unnamed.


### Changes
- History: each row's second line and the key hints use the readable secondary colour instead of the faint one, and the empty search box reads "search sessions: …".

## v0.8.21

A prompt cx types is no longer left unsent on a loaded machine.

### Fixes
- **Prompts are no longer left typed but not submitted under load.** Typing into a pane waits up to 15 s for tmux instead of 750 ms, and a screen read that tmux is too slow for is read again for up to 10 s, instead of failing with "preview timed out". Before, on a loaded machine a `--detach --prompt`, a `--replace` hand-off, `cx send` or `cx resume` could type the text and then stop before Enter, leaving it in the box (or not type it at all).

### Known
- A TUI that drops an Enter, or a prompt Claude collapses into `[Pasted text]`, is not yet confirmed and retried; that comes in the next release.

## v0.8.20

Clean names for duplicate files, and a searchable history of past sessions.

### Features
- **History: find a past session and resume it.** `Ctrl+R` on every screen opens the History panel: type what you remember (words, a host such as `docs.example.dev`, `in:<folder>`, `has:question`, `has:artifact`, `dev:<device>`, `today`, `12-16`), results update as you type across every device, and Enter resumes that exact conversation in a cx session on its device. `cx history [QUERY] [--json] [-n N] [--all] [--here]` is the same for agents and the shell. Every Claude, Codex and Antigravity conversation counts, started in cx or not. Ranking (docs/design/history.md) weighs titles, what you typed, the questions agents asked and your answers, artifacts they published, hosts they deployed to and the folder; injected system and skill text is never searched, cron-style repeats collapse into one row, handoff chains into one thread, and each row shows the moment that matched. The index lives in cx's state folder, reads only what transcripts appended since, and builds in the background at low priority.
- **`cx claude|codex --resume-id ID [DIR]`** resumes exactly that conversation (`claude --resume ID`, `codex resume ID`), with `--detach` too (`"resumed": ID`). An id without a transcript in that folder is refused with exit 1, never a fresh or latest one; a conversation already open in cx is attached (`"already_open": true`) instead of a second copy. One still running outside cx (Claude's live session record, or an agent started on that id) is refused until it ends: adopt it instead.
- **Optional summaries.** `cx history --summaries on` writes a 1–2 line summary of each finished session with the local `claude` CLI and a small model, from the index's signals only; `cx history --summarize` runs one pass. Off by default; the ranking does not need them.

### Changes
- In Files, `Ctrl+R` opens History; yazi's invert-selection binding gives way to it (`Ctrl+A` still selects all).
- Helpers advertise `history-v1` (`Operation::History`) and `resume-id-v1` (`CreateSession.resume_id`). Older devices show as "needs newer cx" in History and refuse `--resume-id`.
- **Copies that would clash get a clean numbered name.** With Rename, a copy or move onto a taken name is now `draft-1.pdf`, then `draft-2.pdf`, instead of `draft.pdf.copy-1`. A name with no extension, a dotfile and a folder get the number at the end (`Makefile-1`, `.env-1`, `photos.2024-1`). A file is copied into a remote device by that device's cx, so a device still on an older cx names the copy the old way until it updates.

### Known
- opencode sessions are not indexed yet (its store was not available to check against). Antigravity sessions are listed but resume only through its own `/resume`.
- Only the last extension is kept apart: `a.tar.gz` becomes `a.tar-1.gz` (an assumed choice).

## v0.8.19

`cx kill` finds a worker on another device by its id, and `cx read` of a shell includes its scrollback.

### Fixes
- **`cx kill ID` stops a worker you started on another device without `-d`.** Like `cx read`, `send` and `wait`, it finds the device from the exact id or name of a session this terminal started; before, it looked only on this device ("no session … on innovation"). An id or name that names more than one session, on the device it acts on or (without `-d`) on this one, is refused with each listed by id and device; it never picks your own worker over another session of that name. A `cx-…` or `ext-…` argument is matched against ids only, never names, and an empty one is refused. A device that can list terminals outside CX but fails to is refused rather than stopped blind, and so is a kill by name on this device when its scan for outside terminals was cut short. The confirmation and the "stopped" line name the session's id and device (`stop W5 (cx-…) on odyssey · …?`) and say if its process changed since it started. A worker that has ended is forgotten when it is looked up, so its name no longer hides another session.
- **`cx read` of a shell includes its scrollback.** Output that scrolled off the screen (the first lines of a long command) was missing unless you asked for `--screen --scrollback`; a plain read now shows the last 120 lines down to the prompt (`-n` changes it, up to 500). Every read ends at the prompt, tall panes included; from a device whose cx is older than 0.1.95, or when the history can't be read, it shows the screen alone. Agents still read from their own log. `--json` says whether scrollback came (`"scrollback"`). `--screen --scrollback` now gives the newest lines too (the last 500, or `-n`); it gave the oldest 60 of its window.

### Known
- A remote device's scan for terminals outside CX can be cut short by its time or process budget without saying so, so `cx kill NAME -d DEVICE` there may not see a same-named outside terminal. On this device such a kill is refused.

## v0.8.18

Answer a Claude session's question from elsewhere, and `cx wait` on several sessions no longer crashes.

### Features
- **`cx question ID` and `cx answer ID`: answer a Claude session's question from elsewhere.** `cx question` prints the AskUserQuestion dialog of a waiting Claude session as one JSON line: its questions, headers, options and an identity (`tool_use`). `cx answer ID --tool-use T (--option N… | --other TEXT)` answers the question that `T` names (the question shown: its number, text and options) with the dialog's own keys. A digit picks or ticks an option, ←/→ switch questions, and free text goes into the dialog's "Type something else" row. Before any key, cx refuses unless the screen still shows that question, unanswered, and the choice fits it. That covers a question someone answered in the session, a replaced dialog, and the same headers asked again with other options. cx then checks the screen before and after every key, stops with nothing more pressed if the dialog closes before the answer is complete, and once the dialog is submitted it confirms the answer in Claude's log (a cancel at the device in that moment is reported as not answered). With no answer in the log within 15 s, a dialog still on screen is reported as not answered, and one gone as submitted but not confirmed (`"tool_use": null`). The guards are the same as `cx resume`'s (this device's cx, this user, not your own terminal, nobody typing). Other agents are refused as "not supported" for now.

### Fixes
- **A `cx wait` on several sessions no longer crashes after a few minutes.** Its threads looked up the user name with musl's `getpwuid`, which is not thread-safe (a segfault in memcpy, since 0.8.10); the name is now read once with `getpwuid_r`.

### Changes
- The skill asks sessions peers message to keep one name across hand-offs (`--replace`), and says a message to the bare name reaches the successor.

### Known
- Claude Code 2.1.353 writes an AskUserQuestion call to its log only with its answer, or earlier when something else is logged while its dialog is open, so an open question is read from the screen: only the question on screen has its text and options, and the other questions of a dialog show their header only. Dialogs with option previews (a side-by-side layout) are untested; a layout cx does not recognise is refused, and so is a pane taller than the 60 rows cx reads.
- A person who starts typing in the moment between cx's last look and its next key is noticed only after that key; cx then stops.

## v0.8.17

A hand-off can switch Claude logins without changing what the folder starts with.

### Fixes
- **`--account` with `--detach` is for that session only.** An agent that hands off to another Claude login (`cx claude --detach DIR --account NAME --handoff H --replace`, e.g. to a claude.ai account that can publish Claude Design artifacts) and back (`--account default`) no longer changes the folder's remembered account, which the user's own launches and the hub use. An attached `cx claude --account NAME` still remembers it, as before.

### Changes
- The cx-orchestrate skill describes switching accounts on a hand-off, and asks for the return account in the handoff.
- The skill says what to do when a hand-off fails and cx could not stop the successor (`"moved": false, "stopped": false`): leave it running, log its id and tell the user, instead of killing it.

### Known
- Claude asks before deleting an artifact even with approvals bypassed, so an unattended design session stops at a delete until someone answers.

## v0.8.16

One quiet palette, a folder step wherever a screen has no folder, a visible send-to in Files, and a way for a watchdog to nudge a stalled Claude.

### Features
- **Starting from a device's screen or the hub asks where.** `c x a o s` (and Shift for resume), the New card's letters and Enter, and the hub's start chips open the "Start in" list for that device, with the best default on top (letter, then Enter, is still two keys). Esc from the list brings the card back. The device card reads "folder next · default …" instead of claiming a folder. Files is a folder: its card and keys still start there at once.
- **Send to a device from Files, visibly.** `e` (shown on the Files status bar and in help) sends the marked files, or the hovered one, to a device: its letter, then a browser on that device at the last folder Files showed there, where Enter sends ("⏎ sends N items here · Esc cancels").
- **`cx resume <id> [TEXT]`.** Types TEXT (default "continue where you stopped") into an idle Claude session of this device, by exact id, even when another terminal started it. It refuses a session that is busy, asking a question, holding a draft, typed into in the last 5 s, not Claude, not this user's, or the caller's own; it prints `{"sent":…,"why":…}` and exits non-zero on a refusal. `cx send` keeps its owner-only rule.
- **`cx sessions --json` and `launched_by`.** The listing (same array as plain `cx sessions`) names who started each `--detach` session: `{"pane","session"}`, or null when unrecorded.

### Changes
- **One palette.** Every popup (the New card, choosers, list dialogs, the run panel, the trust prompt) has the same quiet rounded frame with its title in the accent; the accent marks only what is selected. The New card draws no filled key chips: an agent's hue is its letter and name.
- **Violet means pinned.** The held-Shift resume look keeps each agent's hue (↻, capitals, an accent footer) instead of violet, and device letters use five hues without violet (a device's letter may change hue once). A pinned tile's rule is lighter; its `✦N` mark stays bold.
- **Popups dim what is behind them**, as Ctrl+P and the send-to sheet already did.
- The device screen's launch row no longer shows a `here ~/…` folder.

### Known
- `cx resume` works on this device only (no `-d`), and has been checked against a fake Claude, not a real one after an API failure.
- The changed PTY fixtures have not been run on tmux 3.4.

## v0.8.15

Starting work from one card, pins every viewer shares, hand-offs without a cx screen in between, and no folder-trust question to answer by hand.

### Features
- **The New card.** `n` on a device's screen and in Files (also `!` Enter in Files, and Enter on a device with nothing selected) opens a card for the folder: its running sessions first (↑ then Enter attaches), then a card per type the device starts and Devcontainer, each with its letter and remembered mode. A letter starts that type at once (a type never started on that device asks its mode once), Shift+letter resumes its last conversation, Tab changes the folder. It replaces the session chooser.
- **`s` starts a shell** on a device's screen, at once, as `n` did before.
- **The Shift resume look.** Where the terminal speaks the kitty keyboard protocol, cx turns it on while it has the screen (and off before every attach and on exit), and holding Shift turns the New card and a device's launch keys to the resume look. `CX_KITTY_KEYBOARD=0` turns it off; elsewhere every card shows both letters.
- **Resuming an open Claude conversation attaches it.** A resume (`C`, `cx claude --continue`) whose conversation is already open in a live cx session attaches that session ("Already open") instead of starting a second one; the CLI prints its id (with `--detach`, `already_open: true`).
- **Shared pins.** A pin (`P`) is kept by the device that runs the session (`device-pins.json`, by exact runtime identity), so every viewer of that device sees the same pins; the listing carries `pinned_at`. A viewer's own pins move to the device once. A device whose cx is older keeps today's viewer-local pin and says "pinned here only".
- **Pinned sessions stand out.** A pinned tile wears `✦N` and a violet title and rule; Ctrl+P lists them under `✦ PINNED`.
- **Viewers switch to a successor in place.** A hand-off (`--replace`) whose successor runs on the same tmux server moves every viewer onto it in place, with a banner, and no cx screen in between; leaving it later lands on its tile.
- **A successor on another device shows a short card.** A viewer following a successor elsewhere shows a hand-off card ("→ name ² · device") instead of its device screen until it attaches.
- **cx answers the folder-trust question.** For every Claude and Codex launch, the device answers the agent's folder-trust question once, by its option text, and stops once the input box shows (`trust-answer-v1`). This includes Codex 0.174's "Trust this folder?" screen, which a `--detach` launch could not get past before.
- **Pins follow handoffs.** When a session hands off (`--replace`) to a successor on the same device and the two name each other, the device moves its pin to the successor, in its place, once. A pin made on the old session after it handed off stays on it.

### Changes
- Session slot keys start at `d` (`d g q w …`): `s` is the shell key.
- In Files, `!` `s` starts a shell (it was `!` `n`); `!` `n` opens the New card.
- Ctrl+P's pin row names `P`, the key that pins (it said `p`, a session slot key).
- Helpers advertise `pins-v1` and answer `pin_set`; an older helper refuses it explicitly.
- `--replace`'s JSON carries `"stopped"` when a successor could not take over: `true` when cx stopped it, `false` when it could not (then `cx kill` it).

### Known
- The duplicate-resume redirect covers Claude only: a Codex, Antigravity or opencode resume of the last conversation can still open a second session on a conversation already open.
- The Shift resume look has not been checked on a physical terminal yet (fixtures only).
- A 0.8.14 viewer re-attaches the successor once after you detach from it, until that viewer is updated.

## v0.8.14

An orchestrator can hand its place to a fresh session, and everyone watching follows.

### Features
- **`--replace` on `cx <agent> --detach`.** Run from a cx session's own pane (the same check as `cx exit`), it starts a successor (with `--handoff FILE`, it reads the handoff) that takes the session's place: it gets the session's name only if a person chose that name (`-n` or a rename; `-n` picks another), and once it is ready every viewer of the old session, on every device, is moved to it at once. Only then is its first prompt typed. The JSON line carries `"replaces"`, `"moved"` and `"workers"`. With `"moved": false` nothing was handed off: the viewers stay where they were, and a successor that never reported itself ready is stopped by its exact id (the `"error"` says why). With `"moved": true` and an `"error"`, the hand-off happened and only the first prompt was not typed. The old session keeps running, out of sight, until it ends itself.
- **`cx exit`.** A session that has handed off with `--replace` ends itself. It works only after a `--replace`, and only for a caller running in that session's own pane on its own server (checked by walking the caller's process ancestry to the pane); otherwise it refuses ("has not handed off"). It waits at most 10 s for the stop to answer, then kills it and says so; if the stop fails, the next `cx exit` there says why.
- **`cx attach NAME` refuses an ambiguous name.** When a name matches several sessions it prefers the one that has not handed off, and refuses when that still leaves more than one, instead of picking one.
- **Viewers follow a handoff.** The UI, `cx attach` and `cx attach --observe` move to the successor when the session they show hands off, wherever the viewer runs, and only to a successor that names that session as the one it replaces; a read-only watch stays read-only. The UI looks the successor up in the background and says it is following meanwhile (a key cancels it). The UI notes "→ name (handed off)"; a viewer that cannot follow says which session handed off, why, and that it stays.

### Changes
- A session that handed off is drawn faint and last, titled "handed off → name". A successor's title carries a small generation mark (`orch ²`, ` #2` in ASCII).
- A successor on the same device takes over the old session's pin, slot key (only when the two name each other: the successor replaces it and it names the successor; a pin made on the old session after it handed off stays on it) and the workers it started (`cx send`, `cx wait`, `cx read`, `cx kill` by id or name; the old session no longer can). A successor on another device (`-d`) takes no workers.
- The cx-orchestrate skill describes replacing yourself: write the handoff, `--replace`, optionally `cx wait` on the successor, then `cx exit`; it reads `moved` to tell a hand-off whose prompt must be sent by hand from one that did not happen.
- The listing carries `successor`, `replaces` and `generation` for a session (optional fields), and helpers advertise `succession-v1`. A helper without it refuses `--replace` before anything starts ("needs a newer cx").

### Fixes
- Test fixtures' ssh wrappers no longer pass an unknown remote command through to the account's installed cx; anything but the fixture helper and its probes runs `true`.

### Known
- With a read-only viewer attached, text sent with `cx send` can be lost (seen on tmux 3.8).

## v0.8.13

Reading what a worker is doing, messaging it without colliding with a person, and faster routes.

### Features
- **`cx read` reads the agent's own log.** For a Claude or Codex worker you started with `--detach`, `cx read` prints a digest of its conversation log instead of its screen: its state and the call still running on the first line, then one line per prompt, answer, tool call and result, and a cursor. `--since CURSOR` prints only what is new, `--json` gives the same as JSON, `--screen` reads the screen as before. Other sessions are read from the screen.
- **`cx wait` returns the answer.** A settled worker's JSON carries `last`, the last thing it said.
- **`cx sync` takes a direct wired link.** When this device and the other share a LAN with a wired link, the copy goes over it, checked against the device's pinned host key.

### Changes
- OUTSIDE CX opens as a `U` popup card (rising, fading in); it is no longer a panel in the Tab cycle. The card only notes when ⏎ can't simply adopt.
- `cx send` waits up to 30 s while someone is typing into the worker or has left a draft in Claude's input box, then refuses, instead of typing into what they wrote.
- The search for the fastest way to reach a device is shared by every cx command and runs at most once every 10 minutes, in the background.
- The "Start in" folder list shows dot-folders too, after the others (first once you type `.`).
- The cx-orchestrate skill messages local Claude workers with `SendMessage` and leaves routes to cx.

### Fixes
- `cx wait` no longer reports a Claude worker idle between a tool's result and its next step.
- Route probes measured the shared connection rather than the address being tried; each now uses its own connection.
- A route found by another cx process is seen by a running UI instead of being overwritten.

## v0.8.12

LINKS changes form smoothly.

### Changes
- When LINKS switches between the map and its list (a session starts, the screen is resized, another device's screen), the list unrolls top to bottom and the map fades up, instead of snapping. Reduced motion switches at once.

### Fixes
- Near the edge of fitting, LINKS no longer flips between the map and the list as probes change its figures: the list stays until the map has room to spare.

## v0.8.11

A device's LINKS stays clear on smaller screens.

### Features
- **LINKS as a list where the map has no room.** The orbit map draws only when every device fits with its name and figures. Otherwise LINKS lists the network as a tree (each device under the one it is reached through), with who may reach whom, the network, and activity, cpu and round trip in columns. On a row or two it is a strip of devices and how many more. The same keys and taps work.

### Fixes
- Selecting a device reached through another in LINKS highlighted the first link instead.
- At 80x24, LINKS keeps a row instead of disappearing.

## v0.8.10

Orchestration without approvals: model and effort per worker, waiting on many, moving and syncing across devices.

### Features
- **Name a session when you start it.** `cx claude|codex|agy|opencode|shell --name NAME` (`-n`) names the session in `cx sessions`, the UI and `cx kill`; Claude also takes it as its own session name (prompt box, `/resume`, terminal title). Sessions you started with `--detach` can be addressed by that name in every agent command.
- **Detached workers start without approvals.** `--detach` launches bypass approvals unless `--normal` is given, and cx answers the agent's startup questions itself: folder trust and the bypass confirmation (by the option's text, never a blind Enter: Claude's cursor starts on "No, exit"), theme and notices. A sign-in is never answered.
- **Model and effort per session.** `-m MODEL` and `-e EFFORT` on `cx claude|codex` set them for that session only; settings files are not touched.
- **Wait on several workers.** `cx wait A B C` returns the first to settle, match `--for TEXT` or end, on any device; `--all` waits for each.
- **Move a worker to another device.** `cx move ID --to DEVICE [--sync PATH]` writes a handoff, copies it (and the synced folders) there, starts the same agent with the same name, model and permissions, and stops the old one only after.
- **Sync folders between devices.** `cx sync SRC DEVICE:DST` sends only what changed (rsync over cx's own SSH connection).
- **Handoffs travel.** With `-d DEVICE`, a local `--handoff` file is copied there first; `--with FILE` brings more.
- **Route a model family to one account.** `cx claude route fable --to ACCOUNT --for 5h` (or `--until-reset`) sends that family's gateway traffic to one account for a while; it ends by itself on the gateway host ([docs](docs/claude.md)).

### Fixes
- **Faster agent commands.** A poll observes only that session (`session-observe-v2`), every 150 ms here and 300 ms on another device; an agent that reports itself idle settles after 1 s without output. Helper capabilities are kept for 10 minutes. Overhead around a fake 1 s turn: `send` + `wait` 4.4 s → 1.6 s, `--detach --prompt` 4.5 s → 2.5 s.
- **`--detach` failures are JSON.** Every outcome is one JSON line, so a script parsing it never breaks on plain text.
- **`cx send` doesn't type over a person.** If someone typed into the session in the last 5 s, it refuses (`--force` sends anyway).
- **"not launchable" on a device whose login PATH lacks `~/.local/bin`.** The agent is found there and started by its path; the error names the shell that was searched.

### Known
- `cx move` and `--with` copy files of up to 16 MiB; use `cx sync` or `cx copy` for more. Codex context commands were not validated against a live Codex.

## v0.8.8

v0.8.7's features, released: its tag never published because two release checks failed.

### Fixes
- **A command panel keeps its state in view.** A long command shortens in the panel's title (ending in `…`) instead of cutting off `· running`, `· done` or `· exited N`.
- **Stopping the last session no longer errs on tmux 3.4.** The emptied server exits while cx lists sessions, which tmux reports as "server exited unexpectedly"; cx asks once more instead of failing the stop.

## v0.8.7

New or continue in the folder list, and Claude accounts per folder.

### Features
- **New or continue, right in the folder list.** After `c x a o`, a folder where that agent has a past conversation gets a `↻ continue last · 2h ago` row under it: Enter on the folder starts new, ↓ Enter continues, and Ctrl+R opens the agent's own picker of older conversations there. cx knows a folder has history when it saw a session of that agent end there, or, for Claude, from the device's history files (their modification times only; `agent-history-v1`). `C X A O` still resume straight away.
- **Claude accounts per folder.** A device with `cdesign` logins (claude.ai accounts in `~/.claude-design/<name>`, used for Claude Design and artifacts) can start Claude as one of them instead of its plain `claude`. The folder list shows the account a folder uses (`as studio`); Ctrl+A cycles it and remembers it for that folder on that device, shared with every viewer and `cx claude`. On this device a folder with `design/artifacts.json` starts with the default design account until you choose otherwise. `cx claude --account NAME` (or `--account default`) chooses from a terminal. The tile's name ends with the account. A device whose cx doesn't know accounts (`claude-accounts-v1`) is never sent one, and an account that isn't logged in there is refused rather than started as plain Claude.

## v0.8.6

A calmer map: motion only when something happens.

### Features
- **Pings.** When a session asks for you or finishes its work, or a device comes back or drops, a ripple leaves that device on the map and fades in about a second. An idle fleet draws nothing.

### Changes
- The map's stars and orbit rings are gone: devices and links only.

## v0.8.5

The fleet at a glance, a sky that moves, and Files that can reach your drives.

### Features
- **Fleet hub.** `H` shows every device's sessions side by side, with what needs you first; quiet devices share one line.
- **Ambient motion.** Stars, slowly turning orbit rings, and packets riding links with working sessions. It rests after a minute without input and stays off with reduced motion, over SSH, or with `CX_AMBIENT=0`.
- **Files places and drives.** A PLACES rail with free-space gauges; `M` lists drives, mounts unmounted ones (udisks) and unmounts removable ones; `_` makes a relative link.
- **Paste conflicts ask.** Replace all, rename, or cancel, in a cx popup.
- **Start cards** on a device with no sessions, and a reconnect card with a loading animation instead of the text popup.
- **Stale sessions.** Sessions over 2 days old that never worked are marked ◇; `⌫` then `*` stops all of them on a device.
- **"claude in" finds bare words**: `cx` resolves to the launch folder or `~/cx`.

### Fixes
- Orbit rings and links have evenly spaced dots; device LINKS glide like the hub.
- Newer helper capabilities (session rename, recent folders, stop external, devcontainer rebuild) are no longer dropped by an old allowlist.

### Changes
- The "outside cx" panel is a chip on the start row.

## v0.8.4

Scripts and agents can start, drive and stop their own sessions.

### Features
- **Drive sessions from scripts and agents.**
  - `cx claude|codex|shell … --detach` starts a session without attaching and prints its id. `--prompt` or `--handoff FILE` types its first prompt once it is ready, and never into a startup question.
  - `cx send`, `cx read` and `cx wait` type into, read and wait on a session.
  - `cx handoff`, `cx clear --handoff FILE` and `cx compact` rotate an agent's context.
  - Typing reaches only sessions you started with `--detach` from the same terminal, by exact id, and still the same terminal and process. Everything else is refused, with nothing sent.
  - All of these work with `-d DEVICE`.
- **`cx skill install`** adds the `cx-orchestrate` skill, so a Claude session can start and run its own workers, and show one to you in a read-only terminal window.

## v0.8.3

Sessions that show up at once, stop at once, and devices reached the fastest way that works.

### Fixes
- **Stopping a session is immediate.** `⌫⌫` fades the tile out at once and keeps it out until the stop answers; a failed stop brings it back with the reason. A session whose terminal has ended reads `ended`, refuses attach, and stops cleanly.
- **Sessions another tool started on cx's server** (under its own name, without a cx record) preview, attach and stop instead of failing with "invalid managed session identity".
- **Sessions appear promptly.** Unreachable devices no longer hold up this device's listing (two workers are kept for it), a watch's first list is used, and pushed lists keep agents' states current between reports.
- **A paired device that lost cx's key is repaired.** When it refuses cx's key, cx puts its restricted key line back through your own SSH login (never prompting, only to the host key pinned at pairing, appending only); if that cannot log in, the notice says `cx add TARGET`. The device's reason reads `re-pair`.
- **Map links have even dots**: bundled links share one trunk of dots, keep their dots past a label, and down branches stay red.

### Changes
- **A device is reached the fastest way that answers**: its own address, ssh config, overlay, LAN and `.local` are probed together (host key pinned), rechecked every 10 minutes and at once after a failure.
- **Over SSH**, an unmeasured link uses reduced motion (the toast too), bunched wheel reports all scroll, and Ctrl+L redraws the whole screen.
- **OUTSIDE CX rows carry no bar**: the title shows the selection, with a light wash (or `›` without truecolor). A selected tile's text never shifts.

## v0.8.2

Tiles that scroll like a chat, a grid you can walk, folders you can type, and pins that mean something.

### Features
- **Type a path where an agent starts.** In `claude in` (and every agent's), a query that looks like a path (`~/`, `/srv/`, `./`, `src/`) lists that folder's folders on the device, fuzzy-matched on what follows the last `/`, remote devices too. Tab (or Right at the end of the query) completes the selected folder as a shell does; Enter starts there. Without a path, Tab still browses the folder in Files.
- **Pinned sessions come first.** `P` keeps a session at the top of its device's tiles, marked `✦` (`pin` without Unicode), without changing its key, and Ctrl+P opens on a Pinned section. A pinned session that has ended stays there: Enter starts the same agent afresh in its folder on its device (never a resume).

### Changes
- **The tiles scroll by lines and glide**, as a chat's history does: tiles at the edges show in part, and the view slides a few lines a frame to its place (at once with reduced motion). The wheel scrolls three lines a notch and leaves the selection where it is; the next key brings it back into sight.
- **Another panel keeps the tiles where they were.** Ctrl+j to LINKS or OUTSIDE CX no longer scrolls SESSIONS back to the top.
- **`h j k l` and the arrows move through the tiles as a grid**: along a row and down a column, never wrapping round a row's end; down onto a shorter last row lands on its last tile.
- **Ctrl+Down and Ctrl+Up change panel** too (with Ctrl+j/k and Tab).
- **`r` renames on a device's screen** (the selected tile, as in peek; F2 still does). It is never a device's or a session's letter now; a device that had `r` takes the next free letter.
- **agy reads "antigravity"** where an agent starts, on the start row and in help.

## v0.8.1

Panels you leave on purpose, tiles you can read, and only the outside terminals cx can take.

### Changes
- **Only Ctrl+j and Ctrl+k change panel** on a device's screen (Tab and Shift+Tab too): Ctrl+j to the next of SESSIONS, OUTSIDE CX and LINKS, Ctrl+k to the one before. The arrows and `h j k l` never leave the panel they are in, so `j` and `k` scroll through every row of tiles, onto rows out of view, and stop at the first and last. The footer shows `ctrl+j/k panel` when there is another panel.
- **Session tiles are tall enough to read**: at least nine rows (seven lines of the terminal), in two wide columns below 160 columns (three from 160). Many sessions scroll by whole rows instead of shrinking; the LINKS map gives up its room first, down to a small map, and stays on screen.
- **OUTSIDE CX lists only terminals cx can move in.** A terminal whose owner cx cannot reach, or any on a device where moving is impossible (ptrace disabled), is no longer shown: it could neither be previewed nor moved. A device that only needs cx-reptyr or an update still lists its terminals, and ⏎ says how.

### Fixes
- **Tiles no longer spill into the LINKS map**: with many sessions the map vanished and left an empty band; only the rows that fit are drawn now.

## v0.8.0

A device screen in clear panels, sessions you can rename, links that copy what they point to, and every way out of a session back on cx's screen.

### Features
- **A device's screen is three panels: SESSIONS, OUTSIDE CX and LINKS.** Tab and Shift+Tab go from one to the next (Down off the bottom of one and Up off the top do too), the panel with the keys has the accent rule, and Esc brings you back to the tiles, on the tile you left. The footer shows only the focused panel's keys.
- **Terminals outside cx have their own panel and key.** `U` opens OUTSIDE CX on its first row (again: folds it). Each terminal is one row (agent, folder, age), never a tile and never a session key, so cx's own tiles keep their keys and their places; the rule says whether `⏎` can move one into cx, or exactly why not. `⏎` moves one in, `⌫⌫` stops it, Space says why there is no preview.
- **Many sessions scroll.** Past the screen, the tiles scroll by whole rows to keep the selection in view (phones too), and the SESSIONS rule says how many are above and below (`SESSIONS 30  ↑ 6  ↓ 9`). `/ +N more` now counts only sessions without a key.
- **Rename sessions.** Space (peek), then `r`: the field starts with the session's name; Enter saves, an empty name gives it back to its agent, and peek stays open so `Tab r` names the next one. F2 renames the selected tile. A name you give wins over the agent's own title (a moved-in session's too) until you clear it. Devices need this cx (`session-rename-v1`); `r` in peek comes before a device lettered `r`, which `H` then its letter still opens.
- **`R` reloads the device**: its sessions, its terminals outside cx and what it can start, at once, even while a listing is on its way.
- **The map glides again when you change device.** A device letter, the picker's Enter and Esc back slide the map from the old device's to the new one's (160 ms; off with reduced motion, on phones and slow links); only the map moves, and keys act at once.
- **Leaving a session always ends on cx's screen.** After `cx claude`, `cx codex`, `cx shell`, `cx attach` or `cx adopt` (and in the window cx reopens after moving a terminal), `exit`, quitting the agent or Ctrl+\ opens cx on that device's screen: `‹name› ended`, or that session's tile selected. `--no-ui` keeps the old way (back to the shell).

### Fixes
- **Copying a symlink copies what it points to.** A link you select copies its file or folder under the link's name (like `cp -H`), instead of a new link that pointed at nothing on the other device. Links inside a copied folder stay links when they point inside it (or nowhere, or above it, which also stops loops) and are copied as content when they point elsewhere. A link to nothing says so. A link to a file can be moved to another device (the file is copied, then only the link removed). Previews follow a link to a file. A destination that cannot hold links (FAT, exFAT, some SMB) says so instead of `os error 1`, and a paste into the source's own folder makes `name.copy-1`. The device a link is copied from needs this cx (`transfer-follow-v1`); an older one refuses instead of copying the link.
- **Files previews what a link points to.** Resting on a link to a file previews that file (and a long one streams in as you scroll); a link to a folder peeks into that folder, and Enter opens either as its target. The link itself is still what a rename or delete acts on. (Needs cx 0.8 on the device listed; older helpers list links without saying what they point to.)
- **Files shows a change the moment you make it.** A new folder or file (`a`), a rename and a delete appear in the folder at once, the new or renamed entry selected, in both panes when both show that folder, instead of after the device's answer and a fresh listing; that listing still follows and corrects anything the device refused. A folder cx had cached lists the change too.
- **Creating a file in Files finishes.** `a name` (no `/`) sent the empty file's first step and never its second, so the file never appeared, and every file action after it (rename, delete, paste) waited in a queue that never moved again until cx restarted.
- **The cursor is never somewhere you cannot see.** There was a stop past the last tile with nothing drawn (End, `G`, Right, Down could land there and Up did nothing); it is gone. A tile that ends hands the selection to its neighbour on screen, a session or outside terminal appearing never takes it, and a listing that drops the selected tile selects another.
- **Digits are always session keys** on a device's screen (`5` means the same whatever runs), never a count.
- **Map links are straight unless something is in the way.** Links that were nearly level or upright, and a lone device's link, were bent by a bundle's curve that came and went as the selection, folding or screen size changed; a link is now straight, and curves (away from the centre, the same every frame) only around a label in its way.
- **A moved terminal's new window opens on its old monitor.** Its monitor is named to Hyprland (special workspaces included), and a floating box is kept inside the monitor's real area (rotated and scaled ones too); a monitor unplugged since leaves just the workspace.
- **A session that ended no longer says it "remains on the execution host"**, and a remote one says `‹name› ended` once its listing no longer has it.
- **An agent that quits with an error closes its terminal.** Only a launch failure (exit 126 or 127) keeps the pane for 30 s, and only that pane.
- **Quitting an agent soon after it started no longer leaves a blank screen for 30 s.** tmux 3.4 (Ubuntu 24.04) can miss an agent's exit during its first 30 s, when cx waits for the exit status to tell a launch failure; the viewer then sat on an empty pane until the 30 s ran out. cx now has tmux collect any missed exit every 2 s, so you are back on cx's screen within 2 s, and a terminal that ends before creation replies says `terminal exited during startup`, not "unavailable".
- **tmux can no longer move you to another session when yours ends**: cx's server and its own control clients always detach (`detach-on-destroy on`), whatever `~/.tmux.conf` says.

- **cx's sessions are no longer the first thing an out-of-memory killer takes** (v0.7.2's fix, which was not published on its own; see v0.7.2 below).

### Known
- Quitting an agent in a terminal moved into cx returns to that terminal's own shell (its session is the whole old terminal); `exit` there ends it.
- Devices on an older cx cannot rename sessions or follow a link they are copied from; cx says which update they need.

## v0.7.2

cx's sessions are no longer the first thing an out-of-memory killer takes.

### Fixes
- **Sessions in cx were killed first when memory ran out.** cx runs its sessions under a systemd user service, and systemd gives user services an OOM bias of 200 (`oom_score_adj`), so the kernel's OOM killer and earlyoom picked cx's agents before anything else, even with earlyoom's `--avoid`; the same agent in a terminal window had 0. cx's tmux service now starts at 100, the lowest an unprivileged program may set (the user manager's own), and a server started by an earlier cx is lowered in place, with every session process under it, on the first listing after the update (nothing restarts). Moved-in sessions keep their own value; their `cx-reptyr` relays stay at 200 (privileged processes cx may not change).

## v0.7.1

A moved terminal's new window looks and sits like the old one.

### Fixes
- **The new window keeps your terminal's colours.** After cx moves a terminal, its new window now starts through that terminal's own shell (fish, bash, zsh, …), interactively, and then hands over to `cx attach`. Whatever your setup does for every new terminal, such as Caelestia's or pywal's palette sequences, applies to it too, instead of the emulator's default colours.
- **On Hyprland it opens where the old window was.** cx asks Hyprland where the old window sat and opens the new one on that workspace (without switching you there) and, if it floated, at the same position and size, instead of wherever the cursor or focus was. Hyprland 0.57's Lua dispatch and the older rule syntax both work. Other window managers place it as before.

## v0.7.0

Every device a letter away from any device, agents that ask where, and a device map that goes somewhere.

### Features
- **Device letters work on every device's screen.** Another device's letter opens its screen straight from the one you are on (`t` for thistledown from ironbridge), as from the picker; the map under a device's sessions is a way there too (Tab, then Enter on a node, or a tap). Each device takes the first free letter of its name: a device screen's own keys come first (`c x a o n`, `f` files, `e` links, `h j k l`), then devices, then sessions get the letters left, home row first, then the digits. With a typical five-device fleet that is `i t b r s`; sessions get `d g q w y u p z v m`, `1`–`9`.
- **The rarer device-screen verbs moved to Shift** to free those letters: `R` retry, `W` watch, `P` pin, `S` subagents and tasks, `B` access (`E` and `D` as before).
- **Agents ask where first.** `c x a o` (and `C X A O` to resume) open a folder list for that device (`claude in ▏`): where its keys used to start on top (the folder cx was started in, on this device), then its running sessions' folders, cx's recent ones and the device's own zoxide folders. Type to filter, Enter starts the agent there, Tab browses the folder in Files instead; `c` Enter is the old one-step launch. `n` still starts a shell at once. A device's zoxide folders need this cx's helper there (`recent-folders-v1`); older helpers list cx's own folders.

## v0.6.0

cx opens on the device you are on, and terminals outside cx stop crowding it.

### Features
- **cx opens on this device's screen.** Plain `cx` now opens the screen of the machine you ran it on (its sessions, launch keys and links) instead of the all-devices hub, whose tiles repeated every device's screen. `c x a o n` start there in the folder cx was started in, as before.
- **The hub is now the device picker.** `H` (from any screen, Files included) shows the network map, the selected device's vitals, its first sessions as large live screens (only that device's, changing as you move between nodes) and the alert ticker: a device's letter (or `⏎` on its node) opens its screen and `esc` goes back to the device you came from. Esc on another device's screen goes to this device's, and so does Esc Esc from anywhere; on this device's own screen Esc does nothing (Ctrl+C still quits). After a detach you return to that session's device, its tile selected.
- **Sessions that need you elsewhere still show.** When a session on another device is waiting on you, the end of the SESSIONS rule says so in amber (`◆ 1 needs you · ironbridge  H i go`, or `H devices` for several); other devices are checked every 9 s while you are on a device's screen.
- **The map is the device screen's picture.** Under a device's sessions its network map grows into the rows it has (two fifths of a large screen), without a `LINKS` heading until Tab gives it the keys; tiles stop at a calm height instead of stretching.
- **Terminals outside cx fold into one chip.** Shells and agents that cx did not start no longer take tiles and session keys: a device's screen shows one `+N outside cx  ⏎ show` chip at the end of its `start` row (on its own row on phones or with nothing running). Select it (Down from the tiles) and press Enter to show them, then Enter on one moves it into cx as before; Enter on the row again, or leaving the device, folds them. Only the open device is scanned for them.

## v0.5.1

A rename inside an agent now renames its tile.

### Fixes
- **Renaming a moved session in its agent renames it in cx.** A Claude (or other agent) session that was moved into cx from an outside terminal kept the title it had at the move, so `/rename` in Claude changed nothing in cx. Its title now follows the agent's current name, and the title from the move is shown only while the agent's own name can't be read. Sessions moved by earlier versions pick up their current names when listed. Remote devices need this cx.

## v0.5.0

Antigravity and opencode built in next to Claude and Codex (same keys, in-app scrolling), dead terminals never offered, and a moved terminal keeps a window.

### Fixes
- **A terminal that no longer exists is never offered.** Enter on a session that ended a moment earlier no longer says "Attachment failed" and throws you back to the hub: its tile goes with a quiet `‹name› ended · removed` and you stay on the screen you were on (a detach still returns to the hub with its tile selected). Only the device's own check that the terminal is gone removes a tile; any other failed attach (an older or updating cx on the device, a terminal that could not open) keeps it and says why. An `outside cx` terminal that was closed leaves a device's screen within about 6 s (it took up to 30 s), one remembered from the last run shows only once its device lists it again, and a move that finds it closed removes it instead of reporting an error. Enter on a tile of a device cx cannot reach only says why, instead of trying.

### Features
- **Antigravity and opencode are built in.** Google's Antigravity terminal agent (`agy`) and opencode start, resume, stop and show like Claude and Codex, wherever a device's helper finds them: `a` / `o` on the hub (in the folder you started `cx` in) or a device's screen start them in their last mode, `A` / `O` resume the last conversation there (`agy -c`, `opencode -c`), `!` then `a` / `o` in Files starts them in that folder, and the chooser lists `[a] Antigravity` and `[o] opencode`. From a shell: `cx agy` (or `cx antigravity`) and `cx opencode`, with `--yolo` (`--dangerously-skip-permissions`, `--auto`), `--normal` and `-r`; `-p` says to pick inside the app (`/resume`, `/sessions`), as neither has a picker cx can start. opencode runs with its own server (`--standalone`), so stopping the session stops it too. The wheel scrolls their own transcript, as in Codex: agy runs full screen for cx's sessions (a per-run setting, never saved) and opencode with mouse capture (an inline config layer); select text with Shift+drag. A tile cannot say "needs you" for them (opencode keeps permission prompts on its server only; agy's waiting state is unconfirmed), and they are not offered inside containers yet. Their API keys go through `cx secrets set gemini.api_key` plus "expose to sessions" (never the tmux environment); `GOOGLE_CLOUD_PROJECT` and `GOOGLE_GENAI_USE_VERTEXAI` reach new sessions like the Anthropic variables do. Remote devices need this cx's helper to offer them.
- **Keys moved for them.** `a` and `o` are no longer session keys or device letters: **a device's first tile is now `s`** (then `d g q u i y z v m`, `1`–`9`: 19 keys), the empty launch panel resumes with `s`, the keys screen's cards are `s d g`, and **a device whose letter was `a` or `o` gets a new one** (20 letters remain, `g h j k l` after the first 15).
- **Antigravity and opencode tiles show their titles.** A tile of an `agy` or opencode session shows the conversation's own title and whether it is working or idle, read from the agent's local database for exactly that folder (`sqlite3` needed; nothing else of the conversation is read). They do not show "needs you", which neither agent records.
- **A moved terminal keeps its window.** After cx moves a terminal that ran in a single-window terminal app (foot, kitty, alacritty, ghostty, wezterm, xterm, urxvt, st, konsole, tilix, xfce4-terminal, terminator), it opens a new window of the same app in the same folder, attached to the moved session, before closing the frozen one, instead of the window just disappearing. It works when the move was asked for from another device too (the window opens on the terminal's machine). If the window cannot be opened, the old one is closed as before; the notice after the move says which (`its window was reopened attached to cx` / `its old window was closed`).

## v0.4.0

Take ownership that sticks, a stop that works everywhere, sessions that open at once, and cx from a plain terminal (`cx claude`).

### Fixes
- **Moved terminals show up, and stay.** Moving an outside terminal into cx with the installed relay (setcap or sudo) was never seen to succeed, so it ended in "taking unusually long", the session did not open and the old window kept its frozen last screen; closing that window later killed the moved agent minutes afterwards. The move is now seen at once, the session opens, and the emptied single-window terminal is closed for good (terminal servers serving other windows are left alone). Sessions moved by earlier versions are repaired the next time they are listed, so they can be stopped.
- **⌫ asks where you can see it.** On the hub's sessions zone and in peek the stop question now appears on the session (`stop claude · ~/proj? ⌫ again to stop`) instead of being invisible, so the next key no longer silently cancels it; from the map, where no session is in view, ⌫ asks nothing. A remote session stops with one ⌫⌫ even when cx last checked that device over a minute ago.
- **⌫ stops more, and completely.** Split sessions stop whole (the notice counts the panes), processes a session started that left its terminal or ignore hang-ups are ended too (killed after 3 s), and a Claude or Codex agent in a terminal outside tmux can be stopped after its identity is re-checked (hang-up, then kill after 3 s; the window is left to its terminal app). Remote devices need this cx for the last one.
- **New sessions open at once.** `c`, `x` or `n` (and the chooser) attach to the new terminal as soon as it exists, about 60 ms after the key locally, and its shell and agent paint in it as they start, instead of cx waiting behind a loader for the agent's first screen. With a 1 s agent behind a 0.3 s login shell, the agent's first frame went from 1.73 s to 1.32 s after the key (0.02 s over its own startup).
- **No more checking before every launch.** A launch no longer starts login shells to ask `claude --version` / `codex --version` / `codex --help` first: it uses the device's capability check from the last 10 minutes (kept in `providers.json` in cx's state directory), which now runs its probes side by side. A provider found missing there is checked again at launch, so a fresh install works at once, and so is a codex file that changed since (an update or downgrade decides `--no-daemon` again). If a provider was removed since, its pane stays for 30 s with `cx: the launch failed (exit status 127: command not found)` instead of vanishing (tmux 3.3 and later).
- **The launch chooser offers agents straight away.** It lists Claude and Codex from the device's last check, however old, instead of only Shell until a recheck answers.
- **Starting or stopping a session jumps the queue.** Create, stop and adopt run next on their device's lane, ahead of queued session refreshes, network and neighbour probes.

### Features
- **cx from a plain terminal.** `cx claude`, `cx codex` and `cx shell` start a session in this folder (or `DIR`, or on `-d DEVICE`) and attach at once, agents in their last mode (`--yolo` / `--normal` choose and remember it, `-r` resumes, `-p` picks a conversation). `cx kill ID|NAME` stops a session, and `cx adopt [PID|TTY]` moves an agent terminal started outside cx into cx and attaches. `cx claude lend|revoke|list` keep lending your gateway.
- **`cx` then `c`.** Running `cx` in a folder makes that folder where new sessions start on this device. On the hub, a bare `c`, `x` or `n` starts Claude, Codex or a shell there and attaches at once (2 keys from your shell, no file browsing), and `C` / `X` resume the agent's last conversation there. The hub's SESSIONS rule says where, quietly: `here ~/proj/foo` (cut from the left on narrow and phone screens). Device letters are never `c`, `x` or `n` any more (nor `e`), so these keys work with any number of devices; 22 letters remain, `g h j k l` after the first 17.
- **Agents start in their last mode.** cx remembers, per device, whether Claude and Codex were last started in Default or YOLO (`launch-modes.json`, shared by every viewer and the CLI). `c` / `x` on the hub or a device's screen and `!` `c` / `x` in Files reuse it, `C` / `X` resume in it, and the chooser preselects it. On another device's screen, `c x n` start in the last folder Files showed there (else its home). A remembered YOLO on a remote device is checked against its helper first and never starts on an old one; a launch waiting for that check says so when it cannot start.
- **Files: `!` then `c`, `x` or `n`** starts Claude, Codex or a shell in the folder; `!` Enter (or `n` outside a find) opens the full chooser there.
- **Enter on a device with nothing selected** opens the full chooser (agent, then its mode) instead of starting a shell. Removing a device moves from `X` to `D` on its screen (`X` resumes Codex).

## v0.3.5

A hotfix on v0.3.4.

### Fixes
- **A connection blip no longer throws you out of a remote terminal.** When the connection to a device drops while you are attached (ssh lost, reset or timed out), cx stays in the session: its last screen stays up with a quiet `connection lost · reconnecting (2s) · esc to leave` line, and cx reattaches the same session by itself (at once, then after 0.5, 1, 2, 4 and every 5 s), reusing the device's warm connection or opening a new one, on an address seen working if its name stops resolving. You are back in the terminal with no keypress. Esc gives up and returns to the hub with that tile selected; if the session ended meanwhile, cx says so. Ctrl+\ and the `⏏ detach` chip still return to the hub at once, and local sessions are unchanged.
- **Short outages do not drop a terminal at all.** Terminal connections (and the shared connection they ride) now tolerate about a minute of silence (ssh keepalives every 10 s, six missed, TCP keepalive off), so a Wi-Fi hiccup or a brief network switch passes without a reconnect. Background status checks still notice a dead device within seconds.

## v0.3.4

A hotfix on v0.3.3.

### Fixes
- **A device's LINKS is the hub's map.** The links graph at the bottom of a device screen, the link editor and the send-to picker now draw with the hub's nebula: the same dotted, bowed links with evenly spaced dots, colours, clusters, names and state markers, seen from that device.
- **Denser links.** Every link on the hub and in a device's LINKS has about one dot per cell along its curve, as in the approved mockup, each dot with a clear gap.
- **Screens with nothing running are filled, not empty.** A device with no sessions shows a launch row (`c claude`, `x codex`, `n shell`) right under its header and gives the rest of the screen to its links map, which grows to fill it; the hub with nothing running grows its map into the free rows, and a lone device sits in the welcome page's orbits. Every session tile has its own stable key (home row first, then numbers, `/ +N more` past them), recent sessions can be resumed, and recent folders are one key away.
- **Attaching grows the tile to the screen.** A short eased expand from the tile (and a shrink back on detach) that adds at most about 40 ms to an attach; any key skips it, and it is off with reduced motion, on phones and on slow links.
- **Adopt a terminal from another device.** Enter on an `outside cx · ⏎ adopt` tile of a remote device now moves that terminal into cx there and attaches to it, without logging in to that device first. A device that can only move terminals through a sudo prompt (which cannot reach it over SSH) no longer offers a move that fails: its tile offers the one-time setup instead (Enter installs the signed cx-reptyr with cap_sys_ptrace on that device, with one sudo password), and the move then continues by itself. Later moves on that device ask for nothing. When moving is impossible, the tile says exactly why (for example `kernel.yama.ptrace_scope=3`, which only an admin and a reboot can lower).
- **No more "taking unusually long" while you type a password.** A move that asks for your sudo password waits for it (one prompt per move) and only then gives the move its time; it no longer fails while you are typing, which also made a retry ask again.
- **cx-reptyr is found for unreleased builds.** Setting up moving from a cx build whose own release is not published (a hotfix deployed early) takes cx-reptyr from the latest signed release instead of failing with "cx-reptyr download unavailable" or "artifact unavailable".

## v0.3.3

A hotfix on v0.3.2.

### Fixes
- **An unreachable device says why, at once.** Its hub node, its strip and every one of its tiles name the reason (its name does not resolve, connection refused, no route or timed out, host key, authentication) and when it was last seen, within the connect timeout, whichever request found out. No tile stays blank and loading.
- **Devices are reached on addresses seen working.** When a device's own name does not resolve or connect, cx tries, in order, your ssh config's `HostName` for its name, its last overlay (WARP, Tailscale) and LAN addresses from its own interfaces, then `<host>.local`. Each must present the host key already pinned for the original name (strict `HostKeyAlias`), and the one that answers is remembered and shown quietly on the device (`via 100.96.0.12`). cx never changes networking or DNS.
- **Outside terminals on remote devices.** Agent terminals running outside cx's tmux on another device now appear on its screen and the hub as tiles marked `outside cx · ⏎ adopt`, with their agent, folder and age; Enter moves them into cx, or the tile says exactly why it cannot yet. They are not counted as managed sessions.

## v0.3.2

A hotfix on v0.3.1.

### Fixes
- **`n` starts a session in Files.** In the file view, `n` (like `!`) opens the new-session chooser for the current folder, as it does everywhere else in cx. While a find is active, `n` and `N` still move between matches.

## v0.3.1

v0.3.0 was tagged but never published: its release build stopped on a CI runner setting. v0.3.1 is the same release with that fixed.


The new look, released early: the nebula hub, yazi-style Files and the welcome page, with real data behind them, plus opt-in secrets for sessions.

### Features
- **The hub is a nebula.** Devices sit on dotted orbits with bowed dotted links; devices group into clusters by network (a mesh, your LAN, a relay's site or direct links; devices reached over a WARP or Tailscale address join that mesh's cluster even without mesh state on this device), and when they do not all fit, every cluster but the selected one folds into a node with a count and opens when you move into it. Each node shows live cpu, memory and temperature (a sparkline under the node; the selected device's strip reads cpu, `41% of 32G`, `47°` and uptime) and each link its measured round-trip time, all from the devices themselves. Session tiles show their state: `◆ needs you` in amber, `● working` in cyan, idle and running. `H` (Shift+H) returns to the hub from every screen.
- **Files is yazi.** Three columns (parent, folder, preview), yazi's keymap with which-key panels after a prefix key, and your `~/.config/yazi` theme, openers and keymap prepends when they exist; `~` lists every key. `␣` and `v` select several items, `cc` `cd` `cf` `cn` copy a path, directory, file name or name without extension. `'` and a device letter switch the tab to another device (`''` goes back), so `y`, `'` + letter, `p` copies across devices in four keys (`x` moves). Images are sharp: kitty, sixel or iTerm2 graphics, scaled on the device to the preview's pixel size. Listings are instant: cached folders paint at once, others stream in, and the next folders are fetched ahead. yazi's history back and forward are Alt+← and Alt+→, since `H` is the hub, and `!` starts a session in the folder. `q`, or Esc once there is nothing left to clear, leaves Files, and the header's `‹ back` is tappable.
- **A welcome page** with concentric dotted orbits greets a first start, while this device is still alone, and shows it in the middle of its orbits.
- **Secrets for agent sessions, opt-in.** In the keys screen (`K`), `e` exposes the selected secret to new sessions on this device (off by default) and `v` names its variable (`anthropic.api_key` → `ANTHROPIC_API_KEY` unless you change it). New shell, Claude and Codex sessions started here then have it in their environment; running sessions, other devices and containers never get it. The value never reaches argv, tmux's environment or options, logs or any file but the secrets store (docs/secrets.md).

### Fixes
- **No stray keystrokes at startup.** A terminal's late answer to cx's startup probe (kitty's graphics reply, for example) is no longer read as typed keys, which could open yazi's shell prompt in Files and type into it.
- **Every link on the hub has the nebula style:** evenly spaced dots on every curve, selected or not, with no solid or stepped runs.


### Changes
- **Works with v0.2.2 and v0.2.1 both ways.** Sessions list, preview, attach and detach across versions, and updating keeps running sessions, their processes and their tmux settings. Images inside tmux (kitty, iTerm2) need tmux's passthrough, which cx sets only when it starts a server, so sessions already running get it after their server next starts.

### Known
- Enter → attached is about 10 ms slower than v0.2.2 (about 50 → 60 ms in the test harness). Fixed in v0.3.1.

## v0.2.2

Fixes from using v0.2.1 every day: half terminals, transparent terminals, the network's lines, the session previews and moving around with the keyboard.

### Fixes
- **Half terminals.** cx no longer panics at 80x48, 95x50 and other narrow, tall sizes (`hub.rs:43 min > max`). Every view now renders at every size from 20x5 to 250x80, checked by a test over all of them with 0 to 7 devices, unreachable and never-seen devices, no meshes, long names, many sessions and empty previews. A second test draws every overlay of the app (the command panel, New session, dialogs and choosers, the context menu, the find, transfer and typing bars, containers, the toast, the file preview and the palette) at every size from 1x1; it found the command panel panicking below 20 columns (`rendering.rs:807 min > max`) and the choosers and menu drawing past tiny frames, now fixed.
- **Session previews load.** Every tile on the hub and in a device shows its session's screen within one round trip (from memory once seen) and refreshes every 2 s. Before, only the selected session was ever captured, so the other tiles stayed blank. Only the tiles on screen are captured, and with more remembered screens than the 32 kept, one off-screen screen is forgotten at a time, so a large fleet never blanks the tiles you see.
- **One message per problem.** A device that does not answer background requests (watch, previews, jobs, identity) is reported by the hub ticker with its retry key, no longer also by an error toast over the tiles.
- **Esc, another key, Esc** is no longer read as a double Esc (which goes to the hub), for example Esc out of a link editor, an arrow, ⏎ and Esc again.
- **A fresh shell** on a busy machine no longer reads `recent: env` (panes start through `exec env`).
- **Previews:** syntax colours use bright blue instead of ANSI blue, which was nearly unreadable on dark terminals, and Markdown code blocks have rounded corners like every other frame. The keys screen offers `h` for a new secret in its body as in its footer.
- **Arrows never close a popup.** In the new-session chooser Left and Right move between the choices; before, Left closed it. In the agent step Left goes back to the device chooser or device menu that opened it. Only Esc closes.
- **Never-seen devices** say `never seen` instead of an age counted from 1970 (`✕ 20770d`).
- **Find moves with the arrows.** In the palette (`/`, Ctrl+P) the arrows, Ctrl+N and Ctrl+P move the selection you see, and the list scrolls to it; before, the sheet drew the hub's selection and never its own. Left and Right move the text cursor (Home and End too) in the palette, the file search and the list filter, and typing goes where it is.
- **Attach after an update.** A viewer left open while cx was updated can attach this device's sessions again, and a device's helper keeps accepting typing into a session after its binary is replaced. Before, both refused ("Session changed or ended") until restarted: the running process named its own replaced file (`…/cx (deleted)`) to tmux's attach check. cx now hands other programs the new binary at the same install path, only when it is a regular executable owned by you or root.
- **Claude and Codex are offered to bash and sh users.** Started from a terminal, cx's check for `claude` and `codex` stopped for 3 s each and found neither when the login shell was bash or sh (fish worked), so the local new-session chooser left them out. The check now runs without a terminal.
- **Attach guards no longer pile up** in the state directory. A guard is removed as soon as its check passes, so an attach whose terminal closes or whose ssh drops leaves nothing behind. On start, cx removes `attach-guard-*` files (and v0.2.0's `attach-ticket-<hex>` files) that are older than an hour and that no process holds open. It touches nothing else.


### Changes
- **Works with v0.2.1 both ways.** A v0.2.1 viewer works with a v0.2.2 device and the reverse: sessions list, preview, attach and detach, and updating a device keeps its running sessions, their processes and its tmux settings as they were.
- **The hub key is `H` (Shift+H).** It works from every screen, Files and the file preview included, and the footers, help and palette show it. A 65% keyboard has no backtick key of its own. v0.2.1's `` ` `` still works in this release, unlisted, and goes away in the next one.
- **Transparent-friendly.** cx paints no cell backgrounds in its own chrome: none behind chips, keycaps, the selection, tiles, strips, panels, buttons or mesh groups. A device letter is bold in its colour and a key is bold accent text. The selection is the `▌` bar with an accent name, and a button is bold, underlined accent text. Session screens keep the backgrounds their programs drew (diff lines, for example), with no panel around them. The invite's QR code keeps its black and white so it still scans.
- **Curved connections.** On the hub, in a device and in the link editor, links that turn are smooth braille curves (out along one row, into the device along its own), not orthogonal trees with hard corners. Straight runs stay thin lines of the same weight. Password links are dashed along the curve, a one-way link's arrowhead follows the curve, and a closed link carries `⊘`. ASCII keeps the route with rounded `.` and `'` corners.
- **A grid you can walk.** On the hub and in a device the arrows and `h j k l` move between session tiles as they sit on screen, and in the map between nodes. Down from the map enters the tiles (on the first, large one) and Up from their top row returns; Tab switches too. In the map an arrow goes to the nearest node within 45° of its direction (63° when none is that close), never one at right angles, and the opposite arrow always undoes a move (Down Down, then Up Up, comes back); at the map's edge nothing happens instead of a jump. In a device the tiles and its LINKS are the two zones: Tab or Down from the bottom row focuses LINKS, the arrows move between its links, `⏎` opens the selected link's editor, and Up from the top tile row stays put. `⏎` attaches the focused tile and `␣` peeks it. A tap focuses a tile and a tap on the focused tile attaches it. Device letters work as before (`h j k l` stay a device's letter when one has it), and a count repeats a move (`3j`).
- **Key labels.** Space is `␣`, Enter `⏎` and Backspace `⌫` everywhere: footer, help, chips and palette. ASCII says `spc`, `ret` and `bksp`.
- **Key pills.** In kitty, ghostty and wezterm, which draw powerline glyphs themselves, a key is a small rounded pill in the style of yazi: the rounded caps in the key's colour and the key on it, and nothing painted outside the pill. Other terminals keep a bold coloured key with nothing behind it. `CX_NERD_FONT=1` turns pills on (foot with a Nerd Font, for example) and `CX_NERD_FONT=0` turns them off. Phones, 16 colours and ASCII never get pills. A key and its label are one cell apart and pairs two apart (`⏎ open  e link`).
- **No `NETWORK lan` strip** over the hub's map. A device's meshes still show in its vitals strip. The top bar names the hub's focused zone (`cx › network` or `cx › sessions`).
- **Folder previews.** In Files a highlighted folder shows its entries in the third column, as in yazi (`empty folder` when it has none), once the highlight rests, so entering a folder or going back paints its own rows first.
- **Footers keep `? help`** when the row is too narrow for every key; the keys that give way are the last ones. The hub's and a device's tiles say `←↑↓→ move`.
- **Calmer marks.** The link editor shows each direction's chosen policy in its colour and bold, without brackets or underline. A focused zone's label (`▌SESSIONS`, `▌LINKS`) uses the same bar as the selected tile. A device's header lines up under its name's key letter. The peek footer reads `t a s d jump`.
- **The help legend** draws the map's own strokes: braille for a key, dashed for a password, `▶` one way, `⊘` closed.
- **Bigger previews.** Tiles come two or three to a row, are as tall as the screen allows (up to 22 rows) and keep that size while their screen loads. The selection takes two shares of its row, so the hub always has one large live screen (while the map has focus, the session ranked first). A short screen, such as a fresh prompt, starts at the top of its tile, as in the terminal and the peek. On a phone, the selected session's last lines show under its row.

## v0.2.1

The strict review of v0.2.0, issue by issue: 159 confirmed findings, fixed or tracked.

### Fixes
- **Sessions.** An attached session no longer streams its screen to the viewer underneath: the watch ends at every terminal handoff and resumes on return, so detach stays instant after a long attach. A replaced watch's late frame never hides the new first screen. Pushed session lists refresh every 3 s again (titles, running commands, agent state); the watched screen recovers after a failed capture instead of staying "unavailable"; an oversized control-mode capture fails whole instead of dropping rows. `cx orphans` sees cx's tmux control clients, and the attach ticket is one file.
- **Typing into a peeked session** (a tap on its screen) now has clear exits: Ctrl+\, Esc Esc (one Esc still reaches the agent), or a tap anywhere outside the screen, including the typing bar's `ctrl+\` chip and the crumb.
- **Palette "Send Ctrl+\"** works from the hub after a detach: it forwards one to the last session and re-attaches it (selecting it first if its screen is not live yet).
- **Keys.** `gg` is always the first row on the hub (`g` is now assigned to a device only past 20 devices, like `h j k l`). The new-session chooser picks Shell with `n`, as on a device's screen, and its tiles show that key. A pending `e` takes only a device letter; any other key does its usual job. `⌫ s ⌫` moves a stop question to slot `s`. In the link editor Ctrl chords are the keymap's (Ctrl+O no longer refuses a direction), `` ` `` `-` `+` `K` `?` `/` work over it and over the invite, and a second policy change waits for the first.
- **The link editor** draws the link its keys change (never the first stored link); `b` on a device's screen opens it on your link to that device.
- **The hub.** The ticker acts on the device its notice names and never offers another session's slot; a device that was not checked yet is no longer drawn as down, and a stale listing shows `◌` instead of a guessed state; help is the table of the screen you opened it from. Every drawn chip does what its key does. Onboarding's Connect Cloudflare opens the token's masked entry. Light-theme ok/warn colours reach 4.5:1 contrast.
- **Copying.** `y` copies a file's path in Files; on the invite `y` copies the code and `Y` the `cx join` line (or tap either), over the terminal's clipboard escape.
- **Invites.** `cx invite` is the CLI twin of `cx join`, and the line it prints is `cx join <code> <host>`. An invite lasts 30 minutes by default (at most 24 hours); a joiner whose request goes unanswered is told to cancel it. Both sides check that sshd answers on port 22 before pairing. The hub lists the other addresses an invite listens on, and Esc then `+` no longer finds the port taken. Port scans and silent connections no longer count as wrong codes; a refused join keeps a removed device out of automatic pairing.
- **Previews.** A large preview says when it shows only part of the file (`first 4.0 MiB of 6.2 MiB`, `stopped at …`, `partial`); a line longer than a chunk is never split or garbled; streamed code keeps its highlighting across chunks; `G`/End have no 100,000-row limit; Space pages down; `h`/Left in a preview step back like Esc. Markdown streams into one layout, and a list row that fits skips the wrap pass: `G` on a 2 MB Markdown file right after it opens 101 → 5 ms, and opening it 47 → 23 ms (medians of interleaved runs against v0.2.0).
- **Files.** A folder's later pages come from the same snapshot as its first page (no repeated or skipped rows when it changes while listing), or the list restarts keeping the selection.
- **SSH.** Warming a connection runs the edge policy first, so a `none` link opens no SSH master; the master's owner record is written before the master starts; pane capture and input ride the interactive channel.


### Changes
- The WARP Worker accepts only the token the mesh was deployed with for its owner endpoints: run `cx mesh deploy` once after updating, and after changing the token. `--backend cloudflare-warp` now covers only `status` and `ranges`; the rest is `cx mesh` without `--backend`, as before. `cx mesh backends --json` no longer lists capabilities.
- `CX_SECRETS_BACKEND=keyring` is gone (`auto` or `file`); `cx mesh invite --host-key` is gone (both sides use `/etc/ssh/ssh_host_ed25519_key.pub`); `cx edge list` drops its `observed` column.
- Helpers name each watch in its replies and frames; older viewers ignore it, and a newer viewer treats an older helper as before.

## v0.2.0

A new interface and a faster core. Everything below is new since v0.1.95. Numbers are medians of interleaved A/B runs against the v0.1.95 release binary on the same host (release builds, local fixtures, 120x40 PTY).

### Features
- **The hub.** `cx` opens on the network around this device: a calm radial map (this device in the middle, peers around it, devices behind a relay further out; colour is the network, the stroke the access policy), the selected device's vitals, live session tiles ranked by what needs you, and a one-line ticker that pairs each problem with the keys that fix it. One grammar everywhere: a device letter (underlined in its name), then a session slot `a s d g` or a verb (`c x n` new Claude/Codex/shell attached at once, `f` files, `r` retry, `e` + letter the link editor, Backspace twice stops). `` ` `` or Esc Esc returns to the hub, `-` re-attaches the last session, `/` finds anything, `?` shows the keys for the screen you are on. Phones get an indented device tree. The sidebar, Actions panel, view tabs and Network tree are gone.
- **Touch and mouse.** Every node, tile, chip and row is a tap target that does what its key does; a right-click or long press opens the selection's keys as a menu; a tap on a peeked session types into it. Hover never selects.
- **Instant sessions.** A helper `Watch` pushes the session list and the selected screen over one tmux control-mode client per server (polling remains for tmux older than 3.2), the viewer wakes on one channel, and SSH masters stay warm with interactive and bulk work on separate channels. Tiles keep each session's last screen in memory (never on disk). Keystroke echo in a peeked session 101 → 1.5 ms; Enter → attached 83 → 12 ms; detach back to cx 270 → 17 ms; peek (select → screen) 5.8 ms locally and 6.5 ms over SSH, attach over SSH 34 ms.
- **Ctrl+\ detaches** from any managed terminal (or a tap on the `⏏ detach` chip); Ctrl+] and Ctrl+O now reach the application, and the palette's "Send Ctrl+\" delivers a literal one. Running managed servers pick up the binding on the next attach.
- **Faster Files.** Lists are windowed, folders prefetch when the selection settles and Enter reuses that read, previews stream in chunks with a retained layout. First rows of a 1,000 / 20,000 / 100,000-entry folder 124 / 124 / 124 → 45 / 46 / 46 ms; preview first paint (5 MB source / 2 MB Markdown) 105 / 111 → 5.7 / 6.5 ms; preview scroll `j` on the 5 MB file 5.3 → 4.5 ms. A 20,000-entry folder now lists in full (v0.1.95 stopped at 10,000).
- **Mesh backends and short pairing codes.** `cx mesh backends` lists ssh-overlay (the default: built from cx's own SSH, no address range claimed), Tailscale and Cloudflare WARP. Press `+` on the hub (or `cx mesh invite --backend ssh-overlay`) for an 11-symbol single-use code, the line to run on the new device and a QR code of it; the new device runs `cx join <code> <host>` (short for `cx mesh pair`). The invite listens only on this host's mesh/LAN addresses, is rate-limited, checks HMAC-SHA256 both ways and closes on use, expiry or Esc.
- **Secrets.** `cx secrets list | set | get --fd/--exec | rm | migrate` keeps tokens in the OS keyring through `secret-tool` (values on stdin), else in a 0600 file in the 0700 state directory, stored the way an unencrypted SSH key is. `K` on the hub sets or rotates a secret in a masked entry that never draws or logs the value and wipes it on close. The Cloudflare mesh token is injected from the store.
- **Per-edge access policy.** `cx edge list` and `cx edge set FROM TO key|password|one-way|none` set access per link and direction, with a preview of the consequences before `--yes`; `e` + a device letter edits the same policy in the hub (`a p o` / `A P O`, `u` undoes). `none` refuses core sync, pairing and jump routes over that edge before any SSH.

### Fixes
- Enter on a session attaches directly when its device answered within the last minute; a refused attach refreshes the list and says so.
- Identical session captures no longer redraw; Markdown previews lay out once at the width they are drawn; a relay version probe retries a just-written binary that is briefly "text file busy".
- An ssh-overlay invite drains a refused request before closing, so the joiner always reads why it was refused.
- After a detach, the session you left always has a tile on the hub, even when it ranks below the row.


### Changes
- The static release binaries are 16.1 MB (x86_64) and 15.5 MB (ARM64), up from 13.6 MB for v0.1.95 x86_64. The OS keyring is reached through `secret-tool` rather than the keyring crate stack (which added about 5 MB and 84 packages); the QR code adds `qrcode`, which has no dependencies of its own.
- Helpers advertise `watch-v1` and `peer-authorize-v1`; older helpers keep polling and the earlier peer behaviour. Update remote devices to get pushed screens.

## v0.1.95

Includes every change from v0.1.86–v0.1.88 plus the work below, which was previously only deployed locally. (v0.1.93 and v0.1.94 were tagged but not published.)

### Features
- Show live, styled tmux screens beside the session list with cursor-following viewports (stacked on narrower screens), and hover over session rows to preview them. Enter focuses the existing terminal inside CX; Ctrl+] returns to navigation and Ctrl+O opens native attachment. Keys and bounded bracketed paste go only to the verified pane.
- Scroll terminal previews with the mouse wheel, including while focused, and page through all tmux-retained history; forward wheel scrolling to full-screen applications that enable mouse tracking.
- Show identifiable existing sessions with explicit new/history choices, persistent pins first, and saved-folder bookmarks after terminals end; restore bounded navigation caches immediately and mark observed agent presence beside folders.
- Launch installed Claude/Codex agents inside the exact container, user and folder with Default/YOLO permissions and native conversation pickers. Shell is part of the normal New session chooser, which offers only profiles available on the device.
- Preserve conversation titles and distinguish generic labels by folder, provider and runtime.

### Fixes
- Show live terminal previews with tmux older than 3.5 (such as Ubuntu 24.04's tmux 3.4), which lacks a format flag CX read; previews previously failed with "Terminal unavailable".
- Start the managed tmux server again when a stopped cx-tmux unit is still loaded because a pane outlived it, instead of failing with "persistent tmux user service did not start". The error now includes systemd-run's reason.
- Preserve prompt background blocks, multiline terminal colors, pane palettes, dim text and cleared SGR attributes in previews; keep Codex's fallback prompt backgrounds muted in CX-managed terminals.
- Collapse duplicate runtime observations, handle dead panes without hiding live peers, and verify terminal generations before native attachment; reject stale scopes, replies and mismatched creation keys.
- Keep live-preview support after capability refresh, continue external-terminal opening after availability returns, and bound stalled capability and relay-version checks.

## v0.1.88

### Fixes
- cx no longer spins at full CPU after its terminal disappears. When the pty hung up while cx ran in its own process group (so no SIGHUP arrived), the UI loop kept busy-polling the dead terminal and ignored SIGTERM. It now exits when the terminal is gone or it has been reparented to init without a tty, and a watchdog force-exits if a stop signal is not honoured within three seconds.

## v0.1.87

### Fixes
- Opening a session now lands you live and ready to type. If the pane was left in scrollback (tmux copy-mode, entered by scrolling the wheel), re-entering it used to show that read-only view until you pressed a key to dismiss it; a focus attach now cancels copy-mode so input works immediately. The read-only watch (`w`) still preserves the scrollback view.


## v0.1.86


### Changes
- Keep a robot's `.local` name as its enrolled target when adding it through a gateway, instead of pinning one of its DHCP addresses. The gateway resolves the name on each connect, so an address change needs no re-enrollment. Existing IP-pinned devices keep working; remove and re-add them to switch.
- Match the shared-LAN preview rules by robot subnet instead of interface names, and never forward or masquerade into `docker0`.

### Fixes
- Pressing `f` to filter, typing, then Esc now clears the filter instead of leaving the half-typed text applied, so the next `f` starts a fresh search. Refining an existing filter and then pressing Esc restores the previous filter rather than discarding it.
- Speed up container discovery and attachment. Discovery now inspects all containers in a single `docker` call instead of one per container — the slow part, because every Sessions refresh reconciles container scopes through it — and attaching no longer repeats the same container check and helper-setup round-trips several times. On a host with many containers this turns seconds of waiting into a fraction of a second.

## v0.1.85

### Fixes
- Stop the previous session's `Connection to … closed.` / `[detached …]` teardown text from flashing when you open a session. CX now clears the screen as it hands off to the attach, so a slow remote connection shows a clean screen while tmux repaints instead of the stale text, which looked like the session had detached rather than loaded.


## v0.1.84


### Changes
- Set up terminal moving from inside CX: when a device needs the ptrace relay, CX runs the one-time setup (with its admin-password prompt) for you and you retry the move, instead of printing a `cx device ptrace … enable` command to run yourself.

### Fixes
- Fix "unsupported artifact member" when installing the terminal-move relay: the signed `cx-reptyr` release asset is now an accepted download member.


## v0.1.83

### Fixes
- Stop external terminals from vanishing when you try to move them: the adoption record is written only once the move can actually proceed, a leftover record from an interrupted move no longer hides its terminal, and a move that needs a password prompt unavailable on that device (such as a remote host without a no-prompt relay) now fails with a clear message instead of making the terminal disappear.
- List only genuine interactive shells and detected Claude/Codex sessions as external terminals, so a short-lived process that briefly held a pseudo-terminal no longer shows up and then disappears.


## v0.1.82

### Features
- Agent resume offers "Resume · choose session" (`claude --resume` / `codex resume`) to pick from the provider's own session list, alongside "Resume latest".

### Fixes
- Move a terminal into CX asynchronously: the loader animates and the sudo password panel appears without the event loop freezing, instead of hanging with no feedback.
- Stop raising "SSH access unavailable" notices for background external-terminal discovery on unreachable devices.


## v0.1.81

### Fixes
- Always show a session's working directory — the agent's launch directory when CX can't pin its native thread — instead of "Directory unavailable".
- Relabel an agent session when its own control panel switches to another project, following the title the agent displays in its terminal.


## v0.1.80


### Changes
- Show the session loader animation while a terminal is being moved into CX.
- Size a command panel to its output and keep the final output after the command exits; a command that produces no output (e.g. `mkdir`, `echo`) shows only a brief status notice instead of an empty panel.

### Fixes
- Never offer the terminal that is running CX (or any ancestor terminal) as an adoptable session, and don't mislabel a CX-running terminal as a shell.


## v0.1.79

### Features
- Run a folder command (`:`) in a floating panel with live colored output and input instead of leaving CX; Esc closes it, Ctrl+O opens it full screen, and the exit status is shown.
- List shells and Claude/Codex sessions started outside CX (terminal windows, SSH logins, other tmux/screen servers and `docker exec` clients) in Sessions.
- Move such a terminal into CX with Enter, keeping its processes, PIDs and in-progress work running. The now-empty single-window source terminal closes itself; multiplexers and server emulators are left alone. Install the guarded relay with `cx device ptrace NAME install`; each move asks for a password through a panel, with no persistent privilege. `cx device ptrace NAME enable` optionally grants a no-prompt capability relay.

### Fixes
- Keep `cx sessions` managed-only; discover outside-CX terminals through a separate request merged by the UI, so scripts and the CLI are unchanged.
- Wait for tmux to report a command's exit status before the panel settles on "finished", so the real status is shown.
- Never list a CX viewer's own terminal as an adoptable session.
- Build the portable `cx-reptyr` as a static binary with the system compiler.

## v0.1.76

### Fixes

- Create managed SSH directories with explicit private permissions, including on hosts with group-writable umasks.
- Recover an empty directory left by v0.1.75 only when its parent is private and owned; reject nonempty or exposed directories.
- Run the three-helper mesh fixture under umask 0002 and verify bounded legacy-directory recovery.

## v0.1.75

### Features

- Automatically connect all core devices on enrollment, promotion, startup and background retry; directed devices remain excluded.
- Generate device-local dedicated keys, exchange authenticated public metadata and pin managed host trust without changing personal SSH configuration or transferring private keys.
- Verify reverse machine/account identities, repair stale aliases using verified portable endpoints, and reconcile newly discovered core devices into the open panel.
- Serialize inventory/policy mutations and retain removal tombstones so concurrent setup cannot undo local removal or demotion.
- Verify newly installed helpers without scheduling redundant background updates that can outlive enrollment.
- Keep staged key installation compatible with static musl builds through the Linux no-replace rename syscall.
- Add disposable three-helper and native OpenSSH regression fixtures. Old helpers, unsupported routes and offline peers remain pending; active sessions are not restarted.

## v0.1.74

### Fixes

- Unpublished candidate: validation found a redundant background helper update during enrollment. Superseded by v0.1.75.

## v0.1.73

### Fixes

- Unpublished candidate: static builds exposed an unavailable libc renameat2 symbol. Corrected in v0.1.74 using the Linux syscall directly.

## v0.1.72

### Features
- Add explicit reciprocal device pairing with portable account@host endpoints, reverse SSH verification and stable machine/account identity checks. Older helpers report that they need updating.

### Fixes
- Restore Claude terminal transparency and clear opaque window backgrounds left by older CX versions when attaching.
- Keep directory availability warnings out of Codex session titles. Preserve verified native/custom titles; show `codex` when the selected thread is ambiguous.
- Stop reporting local core posture as verified bidirectional connectivity. Preserve receiver-local routes and directed peer policies during pairing.

### Integration
- Pairing requires existing SSH trust/authentication and reachable endpoints; it does not install keys, copy SSH aliases, or modify networking. Each required connection must be paired explicitly.
- Installed binaries and active sessions are not restarted by this release. Updated helpers are needed for the pairing command and remote presentation fixes.

## v0.1.71

### Features
- Keep CX visible with an animated loader while a new terminal starts in the background. Hand off once the first screen has content, with a five-second fallback for intentionally silent programs.

### Fixes
- Report terminal startup exits in the panel instead of attempting to attach to an ended terminal.

## v0.1.70

### Validation
- Publication was blocked by a tmux 2.7 compatibility check. Superseded by v0.1.71, which keeps attachment styling out of shell creation.

## v0.1.69

### Features
- Open the invocation folder in Files on startup; restore prior workspace on update restart.
- Show observed command/agent activity and recent terminal output in Sessions. Press `s` for native task/subagent details.
- Track native project/name changes and launch new Codex terminals with `--no-daemon` and a native thread-name title option when supported. Ambiguous selection shows an unavailable directory; existing sessions remain running.

### Fixes
- Reconcile session/container caches in every view; discard unreachable cached shells and dead tmux panes, and revalidate saved container lifecycles on every listing.
- Recover existing tmux-backed Docker exec terminals from fresh devcontainer evidence without reparenting processes or changing containers.
- Report incomplete container discovery honestly, retain labeled workspace identity, and prefer explicit devcontainer configuration paths.
- Keep session selection stable during pruning and route in-flight replies by device identity across removal/reorder.
- Bound and isolate optional native metadata reads, including exact Codex parent/subagent writer trees.
- Improve Claude question-description contrast with solid default-cell backgrounds while preserving text colors and explicit highlights.

## v0.1.68

### Validation
- Publication was blocked by an older native-name fixture expecting a launch-folder fallback for ambiguous writer identities. Superseded by v0.1.69, which validates an unavailable directory instead.

## v0.1.67

### Validation
- Publication was blocked by an enrollment fixture that assumed Sessions startup. Superseded by v0.1.68, which validates enrollment through the global action palette from Files.

## v0.1.66

### Fixes
- Prevent verbose Dev Container CLI build progress from exhausting the result output limit and falsely reporting a failed rebuild. CLI exit status and machine-readable success checks remain enforced.

## v0.1.65

### Features
- Add fresh-evidence upstream selection for internet sharing, preferring measured throughput and using latency as a tie-breaker.

## v0.1.64

### Fixes
- Repair device-removal confirmation controls so arrow keys, h/l, Enter, and clear button labels work consistently.

## v0.1.63

### Features
- Add `cx reset` for the local CX-managed tmux server, and a confirmation action in the workspace. Reset ends managed sessions; external tmux servers remain untouched.

### Fixes
- Open the workspace after an interactive update finds the current version, with a temporary up-to-date notification.
- Allow Left Arrow to cancel the session/provider chooser.
- Refresh Anthropic environment variables from the execution process before creating managed sessions and after reset.

## v0.1.62

### Fixes
- Remove manual device down/up controls; reachability now retries automatically and recovers after successful contact.

## v0.1.61


### Changes
- Remove manual device down/up controls; reachability now retries automatically and recovers after successful contact.

## v0.1.60

### Fixes
- Make portable tmux source downloads retry transient DNS/network failures and reuse validated per-architecture CI cache entries.

## v0.1.59

### Fixes
- Keep the single-direction marker visible by placing it before long device names.

## v0.1.58

### Fixes
- Update the PTY session chooser fixture to follow capability-aware profile filtering, preventing stale expectations from failing push checks.

## v0.1.57


### Changes
- Replace device access arrows with a subtle `*` only on single-direction devices.
- Add the access toggle to the device edit menu with its current state and next action.

## v0.1.56

### Fixes
- Use subtle `↔` / `→` device access markers with ASCII fallbacks.
- Show only available session profiles in the new-session panel, with matching navigation and shortcuts.

## v0.1.55

### Fixes
- Keep SSH target validation local to the store so the full integration-test fixtures and portable builds compile correctly.

## v0.1.54

### Fixes
- Use the single-cell stacked opposing-arrow glyph `⇄` for bidirectional device posture, retaining `<->` in ASCII mode.

## v0.1.53

### Features
- Add an `e` device edit menu for changing an enrolled SSH alias/address or opening the existing removal confirmation. Address edits preserve machine identity and posture while clearing stale reachability state and old saved routes.
- Quiet all connection failures for devices explicitly marked down, including direct actions, so a powered-off robot cannot produce repeated error notices.

## v0.1.52

### Fixes
- Use the empty-circle down marker again and widen the bidirectional posture marker to `←→` so both states remain legible.
- Passive reachability failures now update the device state without producing an error notification; actionable operation failures still use notifications.
- Document the posture controls and keep the local device protected from access or availability changes.

## v0.1.51

### Fixes
- Widen and space device access arrows so bidirectional and viewer-only posture markers remain legible in the sidebar.
- Remove the persistent unavailable-device count from the footer; connection failures continue through the floating typed notification panel.

## v0.1.50

### Improvements
- Remote devices can be removed from the local CX registry with confirmation (`x` in the Devices panel or `cx device remove NAME`). Removal also clears the saved local policy and SSH jump route.
- Mark a device down with `d` or up with `u`. Down devices show a muted marker, skip background helper/network/provider checks, and do not generate repeated unreachable notices.
- Newly enrolled devices are recorded as bidirectional mesh peers; `b` still toggles an enrolled device back to viewer-only access.

## v0.1.49

### Improvements
- Codex and Claude session launchers now offer a fresh session or the provider-native latest-session resume flow. Resume keeps the selected Default/YOLO permission mode and invokes `codex resume --last` or `claude --continue` directly.
- Existing live CX sessions can still be attached separately, while choosing a fresh session always starts a new conversation.

## v0.1.48

### Features
- Device list rows show clear `↔` (bidirectional) and `→` (viewer-to-device) access markers. Press `b` while a remote device is selected to toggle its local access posture; the local device is protected.

### Fixes
- Integrated the bounded device policy store and CLI promotion/demotion commands into the current release line.


No changes queued.

## v0.1.47

### Fixes
- Keep routine file navigation quiet and shorten copy/cut confirmations. Keybind help stays in the existing hints and Help panel; notifications report outcomes, progress and errors.

## v0.1.46

### Features
- Copy, paste and cut between device files and devcontainers, including container-to-container transfers. Chunks stream through existing authenticated helpers; resumable staging stays at the destination.
- The transfer destination picker distinguishes host files from running containers. Container files support selection, mkdir, rename and guarded delete, with explicit device/container labels in progress.
- Rebuild a devcontainer through its workspace configuration using an explicit confirmation or `devcontainer-rebuild --yes`. Workspace identity must match exactly one container; errors refresh discovery without replaying the rebuild.

### Fixes
- Pin queued file actions to their original host/container scope across navigation. Older helpers reject scoped transfer requests rather than applying container paths to host files.
- Verify complete destination trees before cross-container cut cleanup. Cleanup removes only verified entries and empty directories, retaining new or changed source files.

## v0.1.45

### Improvements
- Floating notifications ease in and out with a short slide and fade; fast redraws run only during transitions.

### Fixes
- Unreachable-device errors notify once per device until a fresh successful helper response, while status and retry behavior remain available.
- Use lowercase `container` for unclassified container session labels, matching `devcontainer` and host session types.

## v0.1.44

### Improvements
- Notices appear in a floating bottom-right panel with colored Info, Success, Warning and Error types. Panels wrap text, preserve search/footer/transfer controls and disappear after five seconds.

### Fixes
- Use lowercase `devcontainer` session labels alongside `shell`, `claude` and `codex`.

## v0.1.43

### Fixes
- Footer notifications align to the bottom right and disappear after five seconds, including while idle. New messages restart the timeout.

## v0.1.42

### Features
- Shared navigation, panel adapters, scoped filters, session menus and rendering live in focused UI modules. Menu labels, shortcuts and dispatch use one choice definition.
- Devcontainer terminals have explicit labels in session rows, selected details and the shell chooser. Classification uses discovery evidence; ordinary Docker and unknown containers remain distinct.
- Keep current status concise and archive historical milestone notes; add a short developer map of the UI modules.

## v0.1.41

### Features
- Container menus offer only shells and read-only files, with no Claude/Codex or agent-permission choices.
- Devices, sessions, containers, network, transfers and dialogs share `gg`, `G`, numbered row jumps and counted movement. Device and transfer lists support focused search/filter without starting work.

### Fixes
- Session chooser buttons use rounded, separated borders and a bold selection marker like the confirmation dialogs. Underlines no longer run through all three button rows; full labels remain visible at narrow and standard widths.

## v0.1.40

v0.1.39 was left unpublished after a final host/container resume-scope correction.

### Features
- Host launches do not offer to resume a container session with the same path/provider.
- Enter in a transfer destination pane confirms sending into its displayed folder; h/l still navigates. Pending submissions are protected against duplicates, and the sidebar animates active transfer progress.
- `w` on a highlighted session opens a read-only watch attachment.
- Remove the redundant SSH terminal action from the sidebar and Ctrl+P; New shell remains the UI terminal entry point.
- `n` opens a compact session chooser on the highlighted device, with c/x/s/d shortcuts and h/l or Left/Right navigation. Device launches use home; Files launches retain the current folder.
- Containers tree for one device or All devices, with evidence-based devcontainer identification, clean Docker names and individual lifecycle actions. Ordinary service containers remain inspection-only until explicitly enabled.
- Persistent container shells, Codex and Claude sessions with Default/YOLO permissions, native terminal passthrough and scoped process termination. Host tmux means containers do not need inner tmux.
- Read-only container files reuse the browser and previews with explicit scope; host transfers and file mutations are disabled there.
- Explicit Dev Containers CLI workspace startup with configuration/hooks confirmation; existing CLI exec honors environment probing and remoteEnv, with Docker fallback for existing containers.
- Engine/start/user identity checks reject stale container scopes. Helpers use private versioned tooling without package/network changes.

### Documentation
- README focuses on getting started and everyday controls; installation, detailed user guidance, development and container details live in linked documents.

## v0.1.38

### Features
- New Codex and Claude sessions offer Default or YOLO permissions for that launch; CLI supports `cx new --yolo`. Codex YOLO bypasses approvals and sandboxing, while Claude bypasses permission prompts. Host provider settings remain unchanged.
- `d` in Sessions now confirms and stops CX-managed Codex and Claude sessions as well as shells, preserving ownership, runtime and single-pane checks. Remote agent-stop and YOLO require updated helpers.

## v0.1.37

### Features
- After authenticated connection, check Linux x86_64/ARM64 support and install the helper plus a signed, fully static portable tmux when absent; preserve existing tools without OS package or profile changes.
- Mask passwords in a compact prompt with F2 and clickable Show/Hide controls.

### Interface
- Stack parent folders, the highlighted current folder and selected item in the Selected side panel; remove duplicate workspace path headers and follow the active split pane.

### Fixes
- Include the robot shell attachment, public-key-first authentication, viewer-mediated updates and device-aware Ctrl+P improvements from the unpublished v0.1.34 candidate.
- Confirm completed command output through the owned tmux server before the single-key detach regression check, drain terminal cleanup output, and create the enrollment fixture directory on clean runners.

### Limitations
- Background robot updates require a connected viewer. Optional PDF converters and coding-agent runtimes remain separate. Internet sharing and full reverse SSH enforcement remain inactive.


## v0.1.34

### Features
- Update enrolled SSH hosts through a viewer-verified, architecture-specific release when the host cannot download it; add `cx update --device NAME` for an explicit check and installation.
- Make Ctrl+P a device chooser for Files, Network, Sessions, SSH terminal and session creation, with visible scope for contextual file/command actions.

### Fixes
- Start a shell directly with `n`, using home from Sessions/Network or the current folder from Files.
- Prefer working public keys before GSSAPI, fixing slow robot authentication that exceeded the helper deadline while retaining authentication fallbacks.
- Fall back to an installed standard terminal type when a robot lacks the viewer's vendor terminfo, preventing immediate shell-attachment failure.

### Interface
- Keep discovered-neighbor connection primary and retain manual **Add by SSH address** in Ctrl+P, with an explicit gateway choice.

### Limitations
- Background remote updates require a connected CX viewer; optional tmux/Poppler/agent runtimes are installed separately. Robot internet sharing remains inactive.

## v0.1.33

### Fixes
- Recover update checks from GitHub API rate limits through the official stable-release page, retaining pinned signature verification and downgrade protection.
- Focus each device's Network view on its own neighbors and interface/route details; All devices keeps the combined expandable hierarchy and refreshes all observers.

## v0.1.32

### Features
- Resolve bounded neighbor hostname hints on each observing host and display names beside addresses in Network.
- Add an ordinary SSH terminal from device actions and All devices, without requiring tmux; exit returns to CX.
- Support minimal immutable-host enrollment and directed access/sharing previews. Sharing previews do not activate networking.

### Fixes
- Preserve the selected gateway for manual Add device; match `.local` names against the observer's discovered addresses before authenticated enrollment.
- Label newly enrolled user@address devices with their authenticated hostname, and explain missing tmux when persistent sessions are unavailable.

### Limitations
- Discovered names are hints, not SSH identity evidence. Reverse lookup may be unavailable; IPv6 link-local name resolution/enrollment needs interface support.
- Robot internet sharing and complete reverse SSH enforcement remain unfinished and inactive.

## v0.1.31

### Fixes
- Normalize tightly duplicated physical wheel reports so a detent moves one row in Sessions and Files; preserve separate fast ticks and keyboard input.
- Keep wheel navigation adjacent while typing file search: visit unmatched rows instead of jumping or wrapping between matches. Preserve the query and keyboard match navigation.

## v0.1.30

### Features
- Click a file preview to focus it for keyboard scrolling. Text previews show a compact scroll percentage on the frame; wheel scrolling follows the panel under the pointer.

### Fixes
- Keep PDF previews in the full workspace while another page loads, preserving panel geometry and mouse targets. Page Up/Down continues to move one page during loading rather than jumping ten pages; rapid navigation coalesces without extra concurrent requests.

## v0.1.29

### Fixes
- Handle mouse-wheel navigation directly throughout the workspace, moving one item per reported step in session and file lists. Avoid terminal fallback that turns a wheel step into accelerated arrow-key bursts. Scroll the panel under the pointer, retain modal/input ownership, and release mouse handling when entering native shells and agents.

## v0.1.28

### Fixes
- Keep external tmux discovery and attachment on the default personal server, even when cx is started inside a managed terminal. Prevent duplicate managed rows with external identities and broken remote attachment paths. Preserve real personal sessions and running processes.

## v0.1.27

### Features
- Follow relative Markdown file links on the document’s device, including percent-encoded filenames and heading anchors. Escape returns through a bounded preview history without losing the file-tree selection. Links ending in / open the linked directory.
- Open links directly with Shift+click where the terminal forwards it, or Ctrl+click. Ordinary click and o inspect the exact destination, including repeated labels and table links. Foot reserves Shift for selection by default.

### Fixes
- Show fresh unnamed shells as New shell rather than a generated identifier or directory label. Switch to the observed running/last-command label as work starts. Recognize older generated shell names by their creation-key hash; preserve custom names and the same running terminal.
- Avoid updater failures when a reused filesystem inode collides with an older rollback filename. Allocate a fresh private backup name without overwriting existing backups, retaining atomic replacement and rollback safeguards.

## v0.1.26

### Features
- Format inline Markdown links with underlined labels. Click a link or press o to inspect destinations; Enter opens an HTTP/HTTPS link in the viewing machine's browser. Previewing never opens links or downloads content automatically.
- Add a bundled, lightweight math preview for common TeX expressions: Greek symbols, operators, scripts, fractions and square roots in dollar or bracket delimiters. Unsupported TeX stays visible as source; no interpreters, TeX packages or network resources are required. ASCII mode retains math source.

### Fixes
- Align soft-wrapped and explicit list continuation lines under their text, including ordered and nested lists. Preserve Unicode widths, code blocks, search and terminal-default backgrounds.
- Keep clickable link regions separate from search underlines so clicking an ordinary search match cannot open an unrelated link picker.

## v0.1.25

### Features
- Render Markdown tables with aligned columns, bold headers and left/right/center alignment. Preserve Unicode widths, escaped pipes and inline formatting; switch to labeled wrapping rows when the preview is too narrow.
- Give fenced code blocks clear boundaries and language labels. Use bundled language grammars for syntax highlighting—including common aliases such as python3, JavaScript and shell—without executing code or requiring an interpreter on the device.

### Fixes
- Match the correct fence marker and length, keeping table-like text inside code literal. Unknown languages and exhausted highlighting budgets degrade to plain code.
- Cache table layout by viewport/source revision and keep preview search highlights, n/N navigation and scrolling aligned after resizing. Preserve terminal-default backgrounds and monochrome formatting.

## v0.1.24

### Fixes
- Render underscore Markdown emphasis in previews: `_text_` uses italics and `__text__` uses bold. Keep underscores within identifiers, escaped delimiters and inline code literal. Preserve Markdown emphasis in monochrome previews without adding colors.

## v0.1.23

### Features
- Find files with `/` without hiding or reordering directory entries. Highlight every exact or fuzzy filename match, then use `n`/`N` to move between matching files with wraparound, just like text-preview search.
- Enter finishes the file search rather than opening a file; Escape clears it. Keep `f` as the separate name filter and show the current match count in the browser footer.

## v0.1.22

### Fixes
- Give blank saved session labels the same native-name lookup and execution-folder fallback as automatically named sessions. Preserve explicit names; Codex conversations without a verified terminal identity still use a folder fallback.
- Reload managed tmux bindings when starting work on an empty persistent server, so updates take effect even after the last session closes. Use a readiness check compatible with older tmux.

## v0.1.21

### Fixes
- Scroll fullscreen Codex’s native chat when its startup mouse policy is stale, instead of opening tmux’s empty `0/0` history buffer. Preserve the running process, draft and application-owned keyboard controls.
- Reject wheel fallback for read-only viewers and foreground editors, and keep empty history from opening copy mode. Older tmux retains guarded ordinary scrollback and requested native mouse input.

## v0.1.20

### Features
- Search text previews live with `/`, case-insensitive fuzzy matching and highlighted results. Use `n`/`N` for next/previous matches without losing the file-tree selection or search.

### Fixes
- Keep `G` within the preview’s actual wrapped content instead of scrolling into a blank screen. Preserve the selected search result after resizing or refreshing a preview.
- Keep loading placeholders out of content search and preserve terminal-default backgrounds in highlighted previews.

## v0.1.19

### Features
- Identify automatically named shells by the running executable or last observed command, without recording command arguments or history. New managed Fish shells capture short commands too.
- Display Claude’s native session name when its PID/start record matches. Read Codex’s native name only when a unique writable session handle establishes the conversation identity; unsupported daemon-backed sessions retain their folder label.

### Fixes
- Preserve explicitly named sessions and stable session ordering as labels change. Resolve default labels on the execution host after canonicalizing the selected folder.
- Remember shell commands with session-scoped metadata compatible with older tmux, including Rocky Linux 8.

## v0.1.18

### Fixes
- Join the file cursor to its filename with a compact chevron and restrained ANSI accent. Remove the detached rail and reversed white highlight, preserving the terminal’s default background.
- Keep inactive pane cursors dim, selection/copy/cut marks separate, and selected file sizes readable. The slimmer gutter gives long filenames more room.

## v0.1.17

### Features
- Organize Network beneath collapsible observing devices. Every LAN address remains a distinct entry; Right/l expands and Left/h folds or returns to its observer. Expansion is remembered within cx.
- Show the selected neighbor’s discovery path, observing interface and saved SSH jumps in selected-item details; J/K scroll longer paths. Known names require fresh, unique authenticated address/link metadata.
- Show the running cx version in the Update menu and update status messages.

### Fixes
- Remove Network’s Evidence column and distinguish an observer’s neighbors from its own addresses.
- Align notices with the footer and shorten update messages for narrow terminals, preserving transparent backgrounds and ASCII output.

## v0.1.16

### Features
- Automatically check SSH ports for current LAN neighbors in the background, with bounded concurrency and 90-second evidence reuse. No scans or authentication prompts run during observation.
- Open account entry directly when selecting a LAN neighbor, preserving its address and gateway for enrollment.

### Fixes
- Remove the manual Check SSH action and avoid per-neighbor checking notifications.
- Preserve port evidence across network refreshes and discard queued checks when their scope changes.

## v0.1.15

### Features
- Network keeps enrolled devices visible alongside separately scoped LAN neighbors, with recent viewer-authenticated access evidence and direct session/files actions.
- Enroll discovered neighbors through their observing device using compact account entry and masked OpenSSH password, key-unlock or verification prompts. New host keys require explicit review of a complete, scrollable fingerprint.
- Reuse a private authenticated SSH connection for ten idle minutes without saving passwords; background checks never open credential dialogs.

### Fixes
- Keep project directory headings directly above their sessions, with spacing before the next group.
- Slim the Add device panel and remove redundant confirmation/cancellation instructions.
- Show a refused neighbor SSH connection as port closed rather than unknown.
- Bound enrollment I/O and cancellation; keep passwords outside application caches, logs, process arguments and environment.

## v0.1.14

### Features
- Replace the file browser's row-wide underline with a solid cursor rail and padded filename highlight. The highlight follows the terminal's default color pair for light/dark contrast; inactive panes retain a quieter cursor, and file marks/copy/cut indicators keep their own colors.

### Fixes
- Recognize an existing user-installed tmux when a noninteractive SSH login omits its directory from PATH.

## v0.1.13

### Features
- Browse neighbors observed across enrolled devices in Network, with device/interface context, explicit SSH-port checks and honest unknown authentication/internet states.
- Connect through an enrolled device using OpenSSH jump routes, including sessions, commands, browsing and transfers. ARM64 enrollment obtains the matching signed helper on the viewer, so an offline robot does not need to download it.
- Give panels consistent padding and focus treatment, aligned colored footer keys, selected session/file context, and useful New session/Add device empty states.

### Fixes
- Keep the selected-file sidebar tied to the focused pane and show the transfer destination separately.
- Prevent background jump-host authentication prompts and reject enrollment that would silently retarget a device on an overlapping network.
- Preserve numeric address ordering and age stale SSH-port observations to unknown.

## v0.1.12

### Fixes
- Reconnect once after an unexpectedly closed session-metadata channel when listing sessions or checking a device. Mutations are never replayed.
- Distinguish SSH connectivity, authentication, host-key and missing-helper failures without displaying raw shell output. Cached sessions show the failure and a Refresh remedy; connectivity loss does not imply a stopped terminal.

## v0.1.11

### Features
- Copy remote application yanks and managed terminal selections into the viewing terminal's clipboard through OSC 52, without forwarding display sockets.
- Select scrollback with Space and arrows, then Enter/y to copy, or drag to select and copy. The managed status strip identifies copy controls.

### Fixes
- Preserve tmux's built-in terminal overrides and keep clipboard configuration idempotent on repeated attachment.

## v0.1.10

### Features
- Automatic signed updates now include accessed SSH devices. Updates run in the background; metadata reconnects after a verified helper upgrade while terminals and transfer jobs keep running.
- Browse multiple PDF pages with j/k, arrows, Page Up/Down or the mouse wheel. A page counter identifies the current page; each wheel step changes one page.

### Fixes
- Coalesce rapid PDF navigation into one pending render and retain the visible page when rendering fails. Escape rejects late responses and restores the browser.
- Show loading and invalid-bitmap states explicitly instead of leaving an empty preview.
- Check for pdfinfo alongside the PDF renderer during installation and enrollment; both come from Poppler.

## v0.1.9

### Features
- Larger image and first-page PDF previews with optional native terminal graphics and a colored-cell fallback.
- Bundled language grammars for source previews and Markdown code fences; highlighting follows the terminal palette and never executes source code.
- Separate outlined confirmation buttons for deleting files and stopping managed shells.

### Fixes
- Decode images and prepare syntax highlighting outside the input/render loop.
- Clear fallback image cells when native graphics finish encoding, and clean up graphics on resize, overlays and return.

## v0.1.8

### Fixes
- Distinguish an absent tmux session server from a failed tmux runtime. Missing libraries or wrapper failures now report an error rather than incorrectly claiming a session has already stopped.

## v0.1.7

### Features
- Preview images, the first page of PDFs, Markdown, source files, tar/tar.gz archive entries and WAV metadata directly in Files. Image/PDF previews use colored terminal cells in this version.
- Press `d` in Sessions to stop a cx-managed shell with confirmation. Agent and external sessions remain protected.
- Compact, consistent confirmation dialogs for file deletion and shell stopping.

### Fixes
- Normalize text line endings and escape terminal control characters in previews; bound image decoding, archive listing and PDF conversion.
- Install PDF, network and terminfo utilities through apt, dnf/yum or pacman. Enrollment checks required host utilities before replacing the helper.
- Resolve detected foreground-agent workspace directories independently of the original shell directory, refreshing generated session titles and attached location labels.

## v0.1.6

### Fixes
- Mouse-wheel scrolling in managed terminals reviews retained conversation scrollback rather than sending prompt-history arrow keys. Applications requesting native mouse input keep those events.
- Escape returns from tmux scrollback to the live terminal; the status strip identifies scrollback mode. Existing running applications may need to refresh their terminal mouse mode.

## v0.1.5

### Fixes
- Preserve viewer colors and default backgrounds when running native folder commands with Fish. Theme loading can respect the cx-only viewer-theme guard without changing ordinary terminals.
- Remove the redundant Run command action from the Actions menu; `:` remains the current-folder command shortcut.

## v0.1.4

### Fixes
- Retain the remote helper’s negotiated native-command capability so supported devices can execute `:` commands instead of incorrectly requesting an upgrade.
- Restore predictable interrupt and suspend behavior for POSIX shell command profiles.

## v0.1.3

### Features
- Simplify Actions around workspace navigation, New session, transfers and enrollment; file operations stay with the file browser.
- Press `n` to create and enter a session on the current device in the focused folder, using its available providers.
- Press `:` to run a command in that device’s current folder with native terminal input and execution-location context. Enter returns after completion; suspended commands offer Resume or Cancel.

### Fixes
- Preserve interactive Fish/Bash/Zsh wrappers and shell builtins while controlling foreground command process groups.
- Guard concurrent session creation, retain long-command editing and scrolling, and distinguish stale capability evidence from unsupported helpers.

## v0.1.2

### Features
- Recognize foreground Claude or Codex launched manually inside a persistent shell, updating its provider badge while retaining the same attachable terminal. Returning to the shell restores the Shell badge.

### Fixes
- Support older tmux color capabilities and bounded capability checks, including user wrappers.
- Parse compact GitHub release responses correctly during bootstrap installation.

## v0.1.1

### Features
- First published stable-channel build of the fleet workspace: persistent shells and Claude/Codex sessions over SSH, shared device context, Files and read-only network observations.
- Create and enter sessions from the selected host/folder; provider choices reflect detected host runtimes. A client-only device can view and enter work on another host.
- Unified file selection, rename, copy/cut/paste and destination-device browsing, with durable transfer jobs and incoming conflict renaming by default.
- Single `Ctrl+]` return from managed terminals while sessions continue running.
- Signed stable-release updates with background checks, idle relaunch and graceful offline preservation.
- User-level bootstrap with signature verification, static Linux x86_64/ARM64 binaries and Ubuntu, Rocky Linux (RHEL-compatible) and Arch installation checks.

### Limits
- Network sharing, full trust/revocation and owned-resource uninstall are not release-ready. Network observation is available.
