# cx

<img src="docs/mark.svg" alt="cx, drawn as one thread that sweeps round the c and flows up through the x, a second thread crossing over it, with small planets at the thread ends" width="300">

**Context, woven across your machines.**

cx is short for *context*, from the Latin *contexere*, to weave together. Your shells and agent sessions are the long threads: they hold through dropped connections, updates and fresh conversations. You, your devices and your agents are the threads that cross them. You attach from any machine, an agent hands its place to a fresh one, and the work carries on as one cloth. The **x** is where the threads cross.

Three rules keep the weave whole:

- **Keep the thread.** A session outlives the terminal, the device and the conversation. When an agent runs out of room, it hands over to a fresh one that reads where it left off, and everyone watching follows.
- **Hand over only at a safe point.** Like a baton in a relay's exchange zone: never mid-turn, never over someone's unfinished line, and never resent if it might already have landed.
- **Show only what was observed.** A device is up because it answered, and a session is yours because its process says so. Whatever cx can't confirm is drawn as unknown, never as fine: a fix, not a guess.

In practice, cx is a lightweight terminal workspace for SSH devices, persistent shells, coding-agent sessions (Claude Code, Codex, Antigravity's `agy`, opencode), files and network discovery. It runs on **Linux x86_64 and ARM64** and works with existing SSH connections, including devices on a mesh network. Coding agents run on the execution device; viewing devices do not need an AI runtime.

## Get started

```sh
curl -fsSL https://raw.githubusercontent.com/1unarzDev/cx/main/install.sh | sh
cx
```

Running `cx` opens the hub, the network map around this device; `f` on a device's screen opens its files (this device's Files start in the folder you launched from). Update restarts restore your previous workspace.

Install as your ordinary user. The installer verifies signed releases and offers to install missing dependencies. See [installation and requirements](docs/installation.md) for supported platforms, optional tools and minimal robot setup.

Add a device using an existing SSH alias or account/address:

```sh
cx add user@host
cx add robot@192.168.0.2 --via laptop
cx add --one-way robot@host      # it never gets a key to your machines
```

Use `--one-way` for robots and machines others also use: you log in to them, and cx gives them no key to this device or your others. Without it a new device becomes a core device, which can log in to your other core devices as they can to it.

A device's screen says `single-direction` for directed (viewer-to-device) access, and the hub draws such a link with one arrowhead. Core devices automatically establish reciprocal access with every other core device when cx starts, after enrollment or promotion, and on background retries. Directed devices such as robots are excluded. On a device's screen press `b` to edit the viewer's link to it in the edge editor (key, password, one-way or none; `cx device promote`/`demote` set the core posture), `E` to edit its endpoint, or `D` to remove it. Reachability reports observed contact; core posture alone does not prove that setup has completed.

Core setup uses an existing authenticated connection to verify machine/account identities and exchange public keys. Each device generates its own dedicated private key; cx never copies private keys or edits personal SSH config/known_hosts. Managed trust is pinned in cx state, and restricted public authorizations are added to `~/.ssh/authorized_keys`. Verified portable endpoints replace stale aliases when necessary; a device on a mesh (WARP, Tailscale) is given to the others by its mesh address rather than one that works only at home. Use `cx device sync` to retry immediately; ordinary cx startup does this automatically. Helpers need v0.1.76 or newer, Linux/OpenSSH, direct port-22 connectivity and a reachable address observed on the authenticated connection. Custom proxy/jump routes stay pending rather than being guessed. Changed pinned identities/keys fail closed. Removal or demotion stops future enrollment; existing SSH authorizations remain and are not automatically revoked. Explicit `cx device pair NAME --return-target user@host` remains available for already configured SSH connections.


You can also find a discovered LAN neighbor in the palette (`/`, after a Refresh on the hub observed the network) and press Enter to connect. **`/` → Add by SSH address** handles aliases and devices discovery cannot reach. Enrollment checks compatibility and installs the helper and missing portable tmux. SSH passwords are masked and not stored.

## Everyday use

`cx` opens on the **hub**: the network around this device, drawn as a map (this device `◉` in the middle, its peers beside it, devices reached through a relay further out), the selected device's vitals, a row of live session tiles (what needs you first) and a one-line ticker that pairs each problem with the keys that fix it. Every device has a letter, underlined in its name. One grammar works everywhere: **a device letter, then a session slot or a verb**.

| Key | Action |
|---|---|
| device letter (`p`, `b`, …) | Open that device: its sessions, ready to attach or start |
| `d g q w …` on a device | Attach the session showing that key (every tile has one; a session keeps it until it ends) |
| `c` / `x` / `a` / `o` / `s` on the hub | New Claude / Codex / Antigravity (`agy`) / opencode / shell on this device, in the folder you started `cx` in, attached at once (`cx` then `c`: 2 keys). An agent starts in the mode (Default / YOLO) it was last started in on that device; the hub's SESSIONS rule shows the folder (`here ~/proj/foo`) |
| `C` / `X` / `A` / `O` on the hub | Resume the last Claude / Codex / Antigravity / opencode conversation there, in that mode (agy and opencode pick older ones inside the app: `/resume`, `/sessions`) |
| `c x a o s`, `C X A O` on a device | The same on that device: this device in the folder `cx` started in, another in the last folder Files showed there (else its home) |
| `n` on a device and in Files | The New card: a card for every type the device starts (and Devcontainer `d`), each with its letter and remembered mode, and the folder's running sessions first (↑ then Enter attaches). A letter starts that type at once, Shift+letter resumes, Tab changes the folder. Where the terminal speaks the kitty keyboard protocol, holding Shift turns the cards (and a device's launch keys) to the resume look |
| Enter / Space | Attach (or open) the selection / peek a session's screen |
| Backspace, Backspace | Stop the selected session: cx-managed, moved in, or an agent terminal outside tmux (any other key keeps it) |
| `f` on a device | Its files |
| `e` then a letter | Edit the link to that device: `a p o` / `A P O` set key, password or off per direction, `u` undoes |
| `H` (Shift+H, or Esc Esc) | Back to the hub from any screen, Files included; Esc goes back one level |
| `-` | Re-attach the last session you detached from |
| `/` | Find anything: sessions, devices, actions, folders, LAN neighbours |
| `K`, `+`, `?` | Keys and secrets, invite a device, help |
| Tab on the hub | Switch between the network map and the session tiles |
| Ctrl+\ (or tap `⏏ detach`) in a managed terminal | Return to cx; the session keeps running. Ctrl+] reaches the application |
| `w`, `p`, `t` on a device | Watch read-only, pin/unpin, inspect agent tasks |
| Ctrl+C in cx | Exit the viewer; sessions keep running |

Every node, tile, chip and row is also a tap target that does what its key does; a right-click or long press shows the selection's keys as a menu. The palette's **New session** (and `!` then Enter in Files) opens the full chooser: Shell, Devcontainer and the agents available on the device (`[c] Claude`, `[x] Codex`, `[a] Antigravity`, `[o] opencode`; only those its helper found), existing sessions in that folder by name and observed state, then **Default** or **YOLO** permissions for that launch (YOLO bypasses the agent's normal approval protections). cx does not choose a conversation by recency. Detaching lands on the hub with the tile you left selected, so Enter or `-` re-attaches.

From a plain terminal, without the UI:

```sh
cx claude                 # Claude in this folder, in its last mode, attached (Ctrl+\ detaches)
cx codex --yolo ~/proj    # Codex in ~/proj in YOLO (remembered as Codex's mode on this device)
cx claude -r              # resume the latest Claude conversation here (-p: choose one)
cx agy                    # Antigravity here (alias: cx antigravity); -r resumes its last
cx opencode --yolo        # opencode here with --auto, its own server (stopping it stops both)
cx shell -d thistledown   # a shell on another device, in its home
cx kill <id|name>         # stop a session (asks first; -y skips)
cx adopt [pid|tty]        # move an agent terminal started outside cx into cx and attach
```

`cx claude lend|revoke|list` still lend your Claude Code gateway; a folder with one of those names is `./list`.

In **Files**, cx is a yazi clone: three columns (parent, folder, preview), yazi's keymap with which-key panels, and your `~/.config/yazi` theme, openers and keymap prepends when they exist; `~` lists every key. `y` or `x`, then `p`, copies or moves the selection; `'` and a device letter switch the tab to that device (`''` goes back), so a paste there is a transfer. `e` sends the selection through the device picker. `n` (or `!` Enter) opens the New card for the folder, where `c` starts Claude in 2 keys (`n c`); `!` then `c`, `x`, `a`, `o` or `s` starts Claude, Codex, Antigravity, opencode or a shell there directly (an agent in its last mode). `H` is the hub, so yazi's history back and forward are Alt+← and Alt+→. Images preview through the kitty, sixel or iTerm2 protocols where the terminal has one. Incoming conflicts rename by default; overwrite is explicit. See the [user guide](docs/user-guide.md) for file operations, previews, clipboard, scrolling and all controls.

Refresh on the hub (palette **Refresh**) observes each device's network; its LAN neighbours then appear in the palette. Devices reachable through another host use saved SSH jump routes. Internet sharing and full reverse-access enforcement are still in development; see [robot mesh sharing](docs/robot-mesh-sharing.md).

Devices you own pair over SSH with a short code: `+` on the hub (or `cx invite`) shows it, `y` copies it, and the new device runs `cx join <code> <host>`. `cx edge set FROM TO key|password|one-way|none` sets access per link and direction, and `cx secrets` (or `K` on the hub) keeps tokens in the OS keyring or a 0600 file; `e` there exposes one to new sessions on this device (off by default, see [secrets](docs/secrets.md)).

`cx mesh` also sets up a private WARP mesh on your own free Cloudflare account: internet over MASQUE, LANs untouched, the mesh reachable. Devices join with one line (`curl -sL <endpoint>/<code>|sh`) and need no cx. See [mesh](docs/mesh.md). `cx claude lend <name>` lends your Claude Code gateway the same way: one line (`curl -sL <endpoint>/claude/<code>|sh`) configures Claude Code; see [claude](docs/claude.md).

**Containers** groups Docker containers and devcontainers beneath each device. Join existing work, start a persistent shell or installed Claude/Codex agent (agy and opencode are not offered in containers yet), choose past conversations in the provider’s native picker, browse files, or explicitly start a configured workspace. See the [container guide](docs/containers.md).

cx checks signed updates in the background. You can also run `cx update --check` or `cx update --device NAME`; existing sessions keep running.

## Development

```sh
cargo build --release --locked
cargo test --locked
```

See [development](docs/development.md) for contribution and release notes, [ARCHITECTURE](ARCHITECTURE.md) for the codemap, and [CHANGELOG](CHANGELOG.md) for release changes.
