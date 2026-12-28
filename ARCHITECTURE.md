# Architecture

The UI module table, the session watch path, adoption and stopping in detail: [docs/development.md](docs/development.md).

## The problem

cx is one terminal program that lets a person see and drive many machines at once: persistent shells and coding-agent sessions (Claude Code, Codex, Antigravity's `agy`, opencode), files, containers and the network around each device. It has to work over plain SSH to machines that have nothing installed but the cx binary itself, survive disconnects and binary updates without losing running work, and never guess: a session, container or device is identified by evidence observed on the host, not by a name, a folder or recency.

## How it fits together

One static binary plays two roles.

- **Viewer.** `cx` with no arguments runs the TUI (`ui::run`). It keeps a list of devices and talks to each one through `transport::request`.
- **Helper.** On every enrolled device the same binary runs as `cx helper`, started over SSH. It reads framed JSON requests on stdin and answers on stdout.

A request is an `Operation` (in `src/model.rs`) wrapped in `Request { version, id, op }`; the reply is `Response { version, id, result, error }`. For the local device (`Device.target` is `None`) `transport::request` calls `dispatch` in `src/main.rs` directly. For a remote device it opens, or reuses, an SSH connection running `cx helper` and frames each message as `CX1 <length>\n` followed by the JSON (`transport::frame`, `transport::read_frame`). The helper's loop (`helper` in `src/main.rs`) reads a request and calls the same `dispatch`. `dispatch` is one `match` over `Operation` that hands each variant to its module: `sessions`, `files`, `containers`, `network`, `peers`, `secrets`, `metrics` and so on. So a feature is an `Operation` variant, its handler in a module, and the UI code that sends it; the plain CLI subcommands (`src/cli.rs`) send the same operations.

Per remote device the transport keeps separate helper channels (`transport::Channel`: interactive, capabilities, metadata, files and bulk) so that a long transfer or a big listing never delays keystrokes or a screen capture. Sessions are pushed rather than polled: a `Watch` operation keeps a channel open and the helper sends `evt:<n>` frames when the session list or the watched screen changes.

Sessions live in a cx-managed tmux server per device (socket from `sessions::socket`, config from `assets/tmux.conf`). cx never emulates a terminal: attaching hands the real terminal to tmux, and previews are tmux captures drawn by the viewer. `src/sessions/control.rs` holds one `tmux -C` control client per managed server for change notifications and input.

Viewer state that must persist (devices, edge policy, pins, peer keys, secrets metadata) is small JSON files under `$XDG_STATE_HOME/cx` (default `~/.local/state/cx`), read and written through `store::read_state` and `store::write_state`.

## Codemap

### `src/main.rs`

The `clap` command tree (`enum Cmd`), `run` (which dispatches subcommands, and with none starts the UI), `helper`, `dispatch`, device enrollment (`enroll_target`, `add_via`) and `self_exe`. Every path handed to another process comes from `self_exe`, because after an in-place update `current_exe` ends in ` (deleted)`.

### Protocol and plumbing

- `src/model.rs`: the shared types: `Device`, `Session`, `Operation`, `Request`, `Response`, transfer and container specs. Adding a feature usually starts here.
- `src/transport.rs`: SSH connections, framing, helper channels, retries (`request`, `request_hover`, `list_pages`), address fallback after a failed connect, and the helper install and update path for remote devices.
- `src/store.rs`: the state directory, the device list (`devices`, `save_devices`, `device_guard`), per-device policy and small persisted settings.
- `src/auth.rs`: a short-lived OpenSSH askpass bridge so passwords never appear in argv or the environment.
- `src/update.rs`: signed release checks and installs; the public key is `release-key.pem`, embedded at build time.
- `src/orphans.rs`: `cx orphans`, finding stray cx processes.

### Sessions

- `src/sessions.rs`: the managed tmux server, creating, listing, attaching and stopping sessions (`create`, `list`, `attach`, `stop_operation`), agent providers and their launch modes, command panels, pane capture and input.
- `src/sessions/control.rs`: the tmux control-mode client behind `Watch`.
- `src/sessions/preview.rs`: live, read-only screens of tmux panes.
- `src/session_titles.rs`: session titles and directories from each agent's own structured metadata, never from transcripts.
- `src/adoption.rs`: finding terminals started outside cx by reading `/proc`, and moving one into a managed pane with the `cx-reptyr` relay (built by `scripts/build-portable-reptyr.sh`).
- `src/cli.rs`: `cx claude|codex|agy|opencode|shell`, `cx kill` and `cx adopt` for use without the UI.

### Files and previews

- `src/files.rs`: filesystem operations shared by the local viewer and the helper (`files::handle`).
- `src/transfers.rs`: durable transfer workers between endpoints; the viewer never carries file bytes itself.
- `src/file_preview.rs`, `src/syntax_preview.rs`, `src/markdown_links.rs`, `src/markdown_math.rs`, `src/markdown_tables.rs`, `src/terminal_preview.rs`: bounded, inert previews of file contents; nothing in a previewed file is executed or followed until the user acts.

### Devices, trust and network

- `src/peers.rs`, `src/peer_ssh.rs`: enrollment between devices over existing SSH routes, and the dedicated per-device SSH identity and pinned host keys for core peers. `peers::sync` pairs the core devices; `CoreNode::offered` picks the address each gets of another (a mesh one over one that works only at home), and `peers::withdraw` takes the keys of a device made one-way back.
- `src/host_keys.rs`: whether two addresses are one device, by the SSH host keys kept for them (`kept`, `same_device`). `cx add` asks it before an entry moves to another address.
- `src/edges.rs`, `src/access.rs`: per-link, per-direction access policy (`edges.json`, `cx edge`) and the guard that `transport` checks before opening SSH.
- `src/network.rs`, `src/sharing_lan.rs`, `src/metrics.rs`: read-only network observation, LAN sharing plans, and host vitals.
- `src/mesh/`: `cx mesh` backends. `mod.rs` runs the standalone `mesh/mesh.py` util and the `mesh/worker/` scripts from copies embedded in the binary; `ssh_overlay.rs`, `cloudflare.rs` and `tailscale.rs` are the backends; `ranges.rs` checks address ranges against local LANs; `code.rs` makes pair codes.
- `src/secrets.rs`: `cx secrets`, over the OS keyring with a private-file fallback.
- `src/containers.rs`: Docker containers and devcontainers on enrolled hosts.
- `src/wm.rs`: asking the compositor (Hyprland only) where a terminal window sits.

### `src/ui.rs` and `src/ui/`

`src/ui.rs` owns the shared types (`App`, `Browser`, `Dialog`, `Action`). `src/ui/runtime.rs` has the event loop (`run`). Remote work runs on task workers off the input and render thread, and replies come back through `src/ui/apply/`. `src/ui/viewmodel.rs` turns `App` into the view layer's state, and `src/ui/views/` draws it with no IO. `src/ui/keymap.rs` is the single key table. `src/ui/yazi/` is the yazi-compatible Files keymap and theme. [docs/development.md](docs/development.md) ("UI maintenance") has the table of every `src/ui/` module.

### Outside `src/`

- `tests/`: Rust integration crates (`session_core.rs`, `files_network.rs`, `transfers.rs`, `update_backend.rs`, `regressions.rs`) and the Python PTY and live fixtures. `tests/run_regressions.sh` is the one list of fixtures CI runs; `tests/isolate.sh` sandboxes them.
- `scripts/`: enrollment scripts embedded in the binary (`enroll-helper.sh`, `enroll-tmux.sh`, `enable-ptrace.sh`), portable tmux and reptyr builds, and `release_notes.py`.
- `assets/tmux.conf`: the managed tmux config, embedded.
- `mesh/`: the standalone mesh and Claude gateway utilities, embedded by `src/mesh/mod.rs`.
- `install.sh`: the installer behind the README's one-line install.
- `docs/`: user and developer docs; `docs/design/` holds UI design notes. `research/` holds background research.
- `.github/workflows/`: `ci.yml` (fmt, tests, shellcheck, regression fixtures), `release.yml` (tagged builds, signing), `portable.yml`.

## Invariants

- One protocol version (`version: 1`). New fields are optional with serde defaults, and new behaviour is gated by capability strings, so an old helper refuses an unknown operation explicitly instead of doing something weaker.
- The local device and a remote device go through the same `dispatch`, so a handler cannot tell which one called it and must not depend on it.
- Identity is observed, never guessed: a session is its tmux server, session, pane and process start time; a container is its engine, start time, user, full ID and folder. Names, folders and recency never select one.
- What a device says of itself (machine id, host name, account) proves nothing, and neither does a second login that asks it for another device's key, since it can pass that login on. A device on the list is told by the host key kept for the address cx logged in to (`src/host_keys.rs`).
- Reads may retry after a disconnect; mutations never replay.
- Previews and discovery are bounded and inert: they read with size and time limits and never execute what they read.
- Private keys never leave the device that generated them, and cx never edits the user's SSH config or known_hosts.

## Boundaries

- tmux owns terminal state. cx captures and forwards input but has no terminal emulator.
- SSH (OpenSSH) owns authentication and transport security; cx adds framing and policy on top.
- Agent CLIs (Claude Code, Codex, agy, opencode) are launched and observed, never modified; their metadata is read from their own structured files.
- The mesh backends reuse existing tools (WARP, Tailscale, SSH) and do not change their accounts or ACLs.
