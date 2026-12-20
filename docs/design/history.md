# Session history: index and ranking

`cx history QUERY` and the History panel (Ctrl+R on every screen) find a past agent
session by what you remember about it ("the one where it asked me about orca's
architecture while I had its plan page open", "the one that put the preview on
look.example.dev") and resume it. The ranking is the product: plain text search over
transcripts fails here, because the words you remember are everywhere. About a hundred
harness sessions say "orca" only in injected skill and CLAUDE.md text, and ~150 cron
runs in `orca-program-compute` repeat one runbook prompt that mentions everything.

Code: `src/history/` (`extract.rs` reads transcripts, `rank.rs` scores, `summary.rs`
writes optional summaries, `mod.rs` holds the index, the search and the CLI), the panel
in `src/ui/history_view.rs`.

## What is indexed

Every Claude conversation (`~/.claude/projects/*/*.jsonl`, `CLAUDE_CONFIG_DIR`'s, and
each `~/.claude-design/<account>/projects`, deduplicated by real path), every Codex
rollout (`~/.codex/sessions/**/rollout-*.jsonl`, titles from `session_index.jsonl`),
and every Antigravity conversation (its own metadata cache: title, first prompt,
workspace, time; the conversations themselves are protobuf). Sessions started outside
cx count the same as cx's own. opencode is a TODO: its store
(`~/.local/share/opencode/storage`) is not on any device we could check it against.
Claude's `subagents/` transcripts and Codex's spawned worker threads are their
parent's workers, not sessions of their own, and are not listed.

Per session the index keeps **signals, never transcripts**:

| Signal | From |
|---|---|
| title | custom title (`/rename`, cx's `-n`) > AI title > agent name > the first heading of the handoff the first prompt read (else its file name) > the first real ask |
| first real ask, a few later asks | what a person typed: Claude's `origin.kind == "human"` (older transcripts: text that is not a command caveat, task notification, interrupt marker or continuation summary), and a slash command typed with arguments as `/plan <ask>`; Codex's user messages minus `<environment_context>` and `# AGENTS.md instructions` |
| human turns | the count of those |
| questions | AskUserQuestion / Codex `request_user_input`: time, headers, question, options, the answers given |
| artifacts | Artifact publishes: time, description, file path, the URL's host only (a URL's path can carry a token), whether it was refused |
| hosts, deploy actions | domains (ending in a known TLD, so `scene.html` is not one) in commands up to any heredoc, in a command's description, in WebFetch URLs and in config edits; when the command itself runs a deploying program (`wrangler deploy|pages`, `vercel`, `netlify|firebase|fly deploy`, `npm|cargo publish`, `gh release create`, `docker push`, `*deploy.sh`), its description, else that program and subcommand only (arguments and `VAR=` can carry tokens). The word only in arguments (`grep -r deploy`) is no deploy; heredoc bodies are skipped, what runs after them is not |
| files written | the most written Edit/Write paths; handoff files written (for threads) |
| place | folder (exactly as recorded, since a resume runs there; none recorded is unknown, never guessed from Claude's project folder name), its git repository (a worktree's main repo), branch |
| mode | whether it last ran without approvals (Claude's `bypassPermissions`, Codex's no approvals and no sandbox) |
| lineage | Claude's `continued-in` records; a session whose first prompt read a handoff another session wrote |

Never indexed as search text: system prompts, `isMeta` text (skill bodies, CLAUDE.md),
attachments (skill listings, hook output), thinking, tool-result bodies, API request
mirrors. That exclusion is where most of the ranking's quality comes from: the "orca"
in a harness session's skill listing never reaches the index. Every field is capped and
stripped of control and bidi characters.

**Automated** sessions: the same first prompt (digits folded) in five or more sessions
with at most one typed turn, a headless start (`claude -p`'s `sdk-*` entrypoint, Codex
`exec`) with at most one typed turn, or no typed turn and no question at all.

## Incremental and gentle

The index (`$XDG_STATE_HOME/cx/history/index.json`) records per transcript its inode,
the byte offset read up to and the size it was last read through to its end; a pass
reads only what was appended, newest transcripts first. A file read to its end counts as
indexed even with a trailing line still being written; an empty or unreadable file counts
too (tried again once its size changes), so a finished build reports complete. Lines are streamed with a bounded buffer (a line over 8 MiB is classified by its
first bytes and skipped), and the noise is skipped before JSON parsing from a line's
first bytes (`{"type":"api-request-blob"…`, a `tool_result` nobody waits for, Codex
`event_msg` and tool outputs): most of a transcript's bytes are never parsed. A trailing
line without its newline (a transcript being written) waits for the next pass. The
indexer runs on its own thread at nice 15 with idle I/O priority, under a lock (a second
process searches what is there instead of waiting). The helper operation updates within
800 ms and the panel asks again 1.5 s after each answer while `complete` is false, so a
first build fills in over passes without a busy loop; the CLI builds to the end with a
progress line (best-effort lowest I/O priority, so idle I/O can't starve it). One pass
loads the index once and searches what it just left. A search that fails comes back as
an error, never a crash of the UI worker that ran it.

## Ranking

A query is content words, compounds typed whole (`look.example.dev`, `orca-program`),
intent words, and filters (`in:<folder>`, `has:question`, `has:artifact`,
`dev:<device>`, `today`, `yesterday`, `12-16`, `2026-12-16`). Words are lowercased and
lightly stemmed (questions → question, deployed → deploy); stop words, one-letter words
and a possessive's `'s` drop, and so do past-tense verbs of doing or seeing as typed
(put, developed, built, made, showed, viewed, opened…): they say the remembered moment
happened, which is true of every session.

**Lexical score: BM25F.** For each content term, hits are weighted per field and
length-normalized (k1 = 1.2, b = 0.75), then idf-weighted over all listed sessions:

| Field | Weight | Why |
|---|---|---|
| title | 3.0 | what the session was about, in one line |
| summary | 2.5 | the same, when written |
| questions | 2.0 | the moments a person engaged with (header counted twice: it is the tab the user saw) |
| artifacts | 2.0 | the pages a person looked at |
| first ask, later asks | 1.5 | what the person wanted |
| hosts and deploy actions | 1.5 | what it touched outside the machine |
| folder, repo, branch | 1.0 | where |
| files written | 0.8 | weak: paths repeat across many sessions |

Questions, artifacts and actions (each deploy action and each host) are scored as their
**best single item** (each normalized by an
average question's or artifact's length), not one concatenated field: a session is as
close a match as its best moment, so a planning session with thirteen questions is not
diluted below a session with one. A compound that matches whole scores 1.5× its BM25; if
only all its parts match, 0.6× their sum.

**Coverage.** The fraction of query terms matched (an intent word counts as matched
when the session has that kind of moment) enters as `0.25 + 0.75·coverage²`, so
matching four of five words beats matching one word many times.

**Multipliers**, each for one reason a session is the one you mean:

- *Recency* `0.55 + 0.45·e^(−age/21 days)`: a tie-breaker that fades over weeks, never
  a filter (the session you want may be a month old).
- *You took part* `1 + 0.3·min(1, (typed turns + 2·answered questions)/8)`.
- *Automated* ×0.3, and repeats of one automated prompt collapse into one row with a
  count (`automated ×20`); `--all` expands them.
- *Intent words* — question/asked/answer, artifact/published/web/page, deploy/deployed —
  describe the moment, not its content: ×1.3 when the session has such a moment, ×0.8
  when not.
- *Co-occurrence*: an artifact publish and a question within 5 minutes of each other
  is "it showed me the page and asked me". ×1.6 when the query asks for both kinds of
  moment; ×1.4 more when query words hit both.
- *Aboutness*: `1 + 0.3·(content terms in the title / content terms)`: the same word in
  a title means more than a passing mention.
- *Deployed, not mentioned*: a host typed whole that one of the session's deploy
  actions names: ×1.6, enough to outweigh the same host in a question (the hub session
  that lists every host and asks about one only mentions it).
- *The project you named*: a query word that names a project (`orca`, `harness`):
  sessions there, or titled with it, ×1.15; others ×0.5. A word names a project when
  at least three sessions' repo or folder name holds it and at least half of all
  sessions with that word anywhere are in such a place; `data` or `site`, a scratch
  folder's name and said everywhere, never does. The current folder's repo: ×1.1.

**Threads.** Sessions linked by a handoff (or Claude's `continued-in`) are one row,
the best-matching member with "continued in: <newest>" and the thread's members in
`--json`'s `thread`; `--all` lists each.

**The matched moment.** Each row shows what matched, with its time, so you recognize
it: the artifact and the question asked right after it (when the query asks for both),
else the question or artifact with most query words (ties go to the later one), else a
deploy action naming the host typed, the summary, an action, or the first ask.

No words: the newest sessions first, automated ones collapsed and behind.

### Checked against the two sessions found by hand (12-19)

`src/history/tests.rs` rebuilds both shapes with their decoys (a harness session whose
only "orca" is injected text, twenty cron runs of one prompt, a session that only
mentions the host, a next-step question in the same repo without an artifact); the
right one ranks first in each, and so does each of six rewordings per memory that keep
what was remembered ("…while I had its plan page open", "the one that put the preview on
look.example.dev", the host alone). On a real index (4,300 transcripts, 12 GB) both rank
first too.

## Summaries (optional)

A 1–2 line summary per non-automated session idle over 30 minutes, written by a small
model from a digest of the signals above (never transcript text), cached with the
`end` it was written for. Off until `cx history --summaries on`; `cx history
--summarize` runs one pass by hand. It runs the device's own `claude -p --model
claude-haiku-5-5 --tools "" --disable-slash-commands --no-session-persistence` from a
folder of its own (excluded from the index), so no key or provider setting is added.
The ranking never depends on them.

## Other devices and resuming

`Operation::History { query, limit, all }` (capability `history-v1`) runs the same
bounded update and search on a helper. `cx history` asks every enrolled device in
parallel; a device without `history-v1` is listed as "needs newer cx", one that does not
answer as unreachable, never left out silently. Each row's resume command is the exact
one: `cx claude|codex --resume-id ID [-d DEVICE] DIR` (`CreateSession::resume_id`,
capability `resume-id-v1`), which refuses an id whose transcript is not in that folder
(a Codex id must be whole and its rollout's recorded folder this one; a conversation a
design account keeps names `--account`), attaches the cx session already running that
conversation instead of a second copy, and refuses one still running outside cx (a live
Claude's session record in any Claude config, default, `CLAUDE_CONFIG_DIR` or a design
account's, naming it now; an agent started on that id whose own record hasn't moved on;
a Codex holding its rollout open) until it ends. The panel resumes in the mode the
conversation last ran in, else normal. Rows from another device are cleaned once on arrival (display strings,
an agent cx knows, an exact folder or none).
Antigravity resumes only through its own `/resume`.
