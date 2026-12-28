mod access;
mod adoption;
mod agent_control;
mod auth;
mod cli;
mod containers;
mod edges;
mod files;
mod follow;
mod history;
mod host_keys;
mod markdown_links;
mod markdown_math;
mod markdown_tables;
mod mesh;
mod metrics;
mod model;
mod network;
mod orphans;
mod peer_ssh;
mod peers;
mod pins;
mod questions;
mod restore;
mod secrets;
mod self_clear;
mod session_log;
mod session_titles;
mod sessions;
mod sharing_lan;
mod store;
mod succession;
mod sync;
mod syntax_preview;
mod terminal_preview;
mod transfers;
mod transport;
mod trust_answer;
mod typed;
mod ui;
mod update;
mod volumes;
mod wm;
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use model::*;
use std::{
    io::{BufReader, Write},
    process::{Command, Stdio},
};
#[derive(Parser)]
#[command(
    version,
    about = "Context, woven across your machines: one terminal workspace for your devices, sessions and agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}
#[derive(Subcommand)]
enum Cmd {
    #[command(hide = true)]
    /// Keeps what a restart needs of each session; cx starts it under its tmux server.
    SessionSaver,
    /// Sessions a restart of the device ended: list them, start them again, or drop them.
    ///
    /// Without ids or `--all` it lists them. A restored session keeps its cx id: Claude and
    /// Codex resume their conversation (one that was mid-turn is told of the restart and to
    /// continue), a shell opens in its folder under what it showed. Nothing starts by itself.
    Restore {
        /// Exact session ids, from the list.
        ids: Vec<String>,
        /// Every one of them.
        #[arg(long, conflicts_with = "ids")]
        all: bool,
        /// Drop them from the list instead.
        #[arg(long)]
        dismiss: bool,
        /// Put dismissed ones back on the list: these, or the last dismissed (30 days).
        #[arg(long, conflicts_with_all = ["all", "dismiss"])]
        undo: bool,
        #[arg(short, long)]
        device: Option<String>,
        /// Save this device's sessions now, as before a restart (else every 30 s).
        #[arg(long, conflicts_with_all = ["ids", "all", "dismiss", "undo", "device"])]
        save: bool,
        /// Before a restart: ask every agent at work here to stop at a checkpoint, wait
        /// until they have, and save.
        #[arg(long, conflicts_with_all = ["ids", "all", "dismiss", "undo", "device", "save"])]
        prepare: bool,
        /// How long `--prepare` waits, in seconds.
        #[arg(long, default_value_t = 900, requires = "prepare")]
        timeout: u64,
        /// No restart after all: the agents `--prepare` stopped go on.
        #[arg(long, conflicts_with_all = ["ids", "all", "dismiss", "undo", "device", "save", "prepare"])]
        cancel: bool,
        #[arg(long)]
        json: bool,
    },
    #[command(hide = true)]
    NativeWheel {
        pane: String,
        direction: String,
        x: u16,
        y: u16,
        client: u32,
    },
    #[command(hide = true)]
    NativeCommand {
        payload: String,
    },
    Update {
        /// Update an enrolled SSH device, using this viewer's internet if needed.
        #[arg(long, conflicts_with_all = ["check", "automatic"])]
        device: Option<String>,
        #[arg(long)]
        check: bool,
        #[arg(long, hide = true)]
        automatic: bool,
        #[arg(long, hide = true)]
        json: bool,
    },
    /// Restart CX's managed tmux server and provider sessions on this device.
    Reset,
    /// List this user's stray cx processes (orphaned, terminal gone, spinning) and stale
    /// restart handoffs; --clean stops the strays and removes the handoffs.
    Orphans {
        #[arg(long)]
        clean: bool,
        #[arg(long)]
        json: bool,
    },
    #[command(hide = true)]
    Restart {
        state: String,
    },
    /// Open (or confirm) the shared SSH connection to an enrolled device now,
    /// so the next request or attach skips the handshake. Never prompts.
    #[command(hide = true)]
    Prewarm {
        device: String,
    },
    /// Search for the fastest way to reach an enrolled device now and remember it
    /// (started in the background by other commands).
    #[command(hide = true)]
    RouteSearch {
        device: String,
        #[arg(long)]
        failed: bool,
    },
    Add {
        target: String,
        #[arg(
            long,
            help = "Connect through an enrolled device using OpenSSH ProxyJump"
        )]
        via: Option<String>,
        #[arg(
            long,
            help = "Enroll an immutable/minimal Linux host without requiring optional terminal/PDF utilities"
        )]
        minimal: bool,
        /// For robots and shared machines: you log in to it, it never gets a key to yours.
        ///
        /// Without this a new device becomes a core device: it and your other core devices
        /// exchange keys, so each can log in to the others. Adding the device again keeps it
        /// one-way; on a core device this takes back the keys cx installed for it.
        #[arg(long)]
        one_way: bool,
    },
    Devices,
    /// Per-edge, per-direction access policy: key, password, one-way or none.
    Edge {
        #[command(subcommand)]
        command: EdgeCommand,
    },
    /// Change a locally approved device access posture or availability hint.
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },
    /// A WARP mesh on your own Cloudflare account, joined by one line (docs/mesh.md): setup, invite,
    /// devices, revoke, audit, teardown, join, leave; --json for tools. The built-in SSH mesh is
    /// `cx invite` / `cx join`, and `cx mesh SUB --backend ssh-overlay` (members, revoke, audit).
    #[command(disable_help_flag = true)]
    Mesh {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Invite a device into the built-in SSH mesh: a single-use code, served here until it joins
    /// (`[--hours H] [--name N] [--address IP] [--port P] [--json]`; the hub's `+`).
    #[command(disable_help_flag = true)]
    Invite {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Join a `cx invite`: `cx join <code> <host[:port]> [--name N] [--json]` (also `cx mesh pair`).
    #[command(disable_help_flag = true)]
    Join {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Start Claude in this folder and attach (`cx claude -h`); lend|revoke|list lend your gateway (docs/claude.md).
    #[command(disable_help_flag = true)]
    Claude {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// OS keyring / private-file secrets (docs/secrets.md): list, set, get --fd/--exec, rm, migrate.
    Secrets {
        #[command(subcommand)]
        command: secrets::Cli,
    },
    /// Open an ordinary login terminal; exit returns without requiring tmux.
    Terminal {
        #[arg(long)]
        device: Option<String>,
    },
    /// Preview preserving robot-LAN sharing; never applies networking changes.
    SharePlan {
        id: String,
        #[arg(long)]
        observation: std::path::PathBuf,
    },
    /// Review directed access policy and an approved recursive SSH path.
    Access {
        from: String,
        to: String,
        #[arg(long)]
        graph: std::path::PathBuf,
        /// Install this approved path for an already enrolled destination.
        #[arg(long)]
        install_route: bool,
    },
    /// Start Codex in this folder (or DIR, or on --device) and attach.
    Codex(cli::LaunchArgs),
    /// Start Antigravity (agy) in this folder (or DIR, or on --device) and attach.
    #[command(alias = "antigravity")]
    Agy(cli::LaunchArgs),
    /// Start opencode in this folder (or DIR, or on --device) and attach.
    Opencode(cli::LaunchArgs),
    /// Start a shell in this folder (or DIR, or on --device) and attach.
    Shell {
        /// Folder to start in: this folder by default (`~` on another device).
        dir: Option<String>,
        #[arg(short, long)]
        device: Option<String>,
        /// When the session ends or you detach, return to the shell instead of cx.
        #[arg(long)]
        no_ui: bool,
        /// Start it without attaching and print its id as JSON (see `cx send`).
        #[arg(long, conflicts_with = "no_ui")]
        detach: bool,
        /// With --detach: once its prompt shows, type this command.
        #[arg(long, requires = "detach")]
        prompt: Option<String>,
        /// Name the session (shown in `cx sessions`; `cx send NAME` etc. for ones you start).
        #[arg(short = 'n', long, value_name = "NAME")]
        name: Option<String>,
        /// With --detach, from inside a cx session: it takes this session's place (see
        /// `cx claude --help`).
        #[arg(long, requires = "detach")]
        replace: bool,
    },
    /// Type into a session started here with --detach (exact id): TEXT then Enter, or keys.
    ///
    /// Only the terminal that started it may, unless it was started with -n NAME: a
    /// named worker takes input from any of this user's terminals (also `clear`, `compact`).
    Send {
        id: String,
        /// The text; several lines go as one paste.
        text: Option<String>,
        /// Send this file's text instead (up to 64 KiB).
        #[arg(long)]
        file: Option<std::path::PathBuf>,
        /// A key after the text: enter, escape, tab, c-c, up, down (repeatable).
        #[arg(long = "key")]
        keys: Vec<String>,
        /// Type the text without pressing Enter.
        #[arg(long)]
        no_enter: bool,
        /// Print what would be sent, and where, without sending.
        #[arg(long)]
        dry_run: bool,
        /// Send even though someone typed into it in the last few seconds.
        #[arg(long)]
        force: bool,
        #[arg(short, long)]
        device: Option<String>,
    },
    /// Type TEXT, then Enter, into an idle Claude session of this device (exact id), whoever started it.
    ///
    /// Refused, with nothing typed, unless it is a Claude session of this device's cx run
    /// by this user, idle (not on a question; not running, unless its turn is over and only
    /// its background subagents run), nobody is typing into it, no draft is in its input
    /// box, and it is not this terminal itself. Someone only looking at it (focus, a click,
    /// the mouse) is waited for, up to 30 s. Prints one JSON line, `{"sent": true|false, "why": null|"reason"}`; exit 0 when sent, 1
    /// when refused.
    Resume {
        /// The exact session id (`cx sessions`); names never select.
        id: String,
        /// What to type.
        #[arg(default_value = agent_control::RESUME_TEXT)]
        text: String,
        /// Type nothing: say whether it would be typed now (`{"ready", "why"}`; exit 1 when not).
        #[arg(long)]
        check: bool,
    },
    /// The question a waiting agent session asks (Claude's AskUserQuestion dialog), by exact id on this device.
    ///
    /// Prints one JSON line, `{"provider", "tool_use", "questions": [{"question", "header",
    /// "multiSelect", "options": [{"label", "description"}], "answered"}], "current"}`, or
    /// `{"question": null, "why"}` and exit 1 when there is none it can read. Only the
    /// question on screen has its text and options.
    Question {
        /// The exact session id (`cx sessions`); names never select.
        id: String,
    },
    /// Answer the question `cx question` showed, with the dialog's own keys.
    ///
    /// Refused, with nothing typed, unless the session is still on that exact question
    /// (`--tool-use`), the choice fits it, and it may be typed into as with `cx resume`
    /// (this device's cx, this user, not this terminal, nobody typing). One key at a time,
    /// each checked on screen. The last question of a dialog submits it. Prints one JSON
    /// line, `{"answered", "submitted", "tool_use", "remaining", "why"}`; exit 1 unless
    /// answered. `tool_use` is the call Claude's log shows answered; null with
    /// `"submitted": true` means not confirmed: the dialog left the screen, but the log
    /// showed no answer within 15 s.
    Answer {
        /// The exact session id (`cx sessions`); names never select.
        id: String,
        /// The `tool_use` that `cx question` printed. (Required; cx checks these
        /// arguments itself, so a missing or non-numeric one is refused as JSON too.)
        #[arg(long = "tool-use")]
        tool_use: Option<String>,
        /// The option number (1-based); repeat for a multi-select question.
        /// (Exactly one of --option and --other; refused as JSON otherwise.)
        #[arg(long = "option", allow_negative_numbers = true)]
        option: Vec<String>,
        /// Type this answer into the dialog's free-text row instead.
        #[arg(long)]
        other: Option<String>,
        /// A check: the question number `--tool-use` names (refused if another).
        #[arg(long, allow_negative_numbers = true)]
        question: Option<String>,
    },
    /// What a session is doing. One you started with --detach: a digest of its agent's
    /// own log (prompts, what it said, tool calls and results; a call still running is
    /// marked), ending with a cursor. Any other session: its screen as plain text (a
    /// shell's last 120 lines down to its prompt, scrollback included; -n up to 500).
    Read {
        id: String,
        /// Only the last N entries (screen: lines; at most 500 with scrollback).
        #[arg(short = 'n', long)]
        lines: Option<usize>,
        /// Read the screen instead of the log.
        #[arg(long)]
        screen: bool,
        /// With --screen: the last 500 lines (or -n), scrollback included.
        #[arg(long)]
        scrollback: bool,
        /// Only what came after this cursor (the last line of an earlier read).
        #[arg(long)]
        since: Option<String>,
        /// Print JSON: entries, cursor and state (or the screen lines).
        #[arg(long)]
        json: bool,
        #[arg(short, long)]
        device: Option<String>,
    },
    /// Wait until a session settles (idle, or waiting on a question): exit 0; 2 on
    /// timeout; 3 when it is gone. Prints its state as JSON.
    Wait {
        /// One or more sessions (ids, or names of sessions you started); with several it
        /// returns when the first one settles, matches or ends (--all: every one).
        #[arg(required = true)]
        ids: Vec<String>,
        /// With several sessions: wait for all of them, not the first.
        #[arg(long)]
        all: bool,
        /// Seconds without output that count as settled.
        #[arg(long, default_value_t = 3)]
        quiet: u64,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        /// Wait for this text on its screen instead.
        #[arg(long = "for")]
        text: Option<String>,
        #[arg(short, long)]
        device: Option<String>,
    },
    /// Start a fresh conversation in an idle agent started here with --detach, then
    /// have it read a handoff (or --discard its context). A named worker (-n): from any of
    /// your terminals.
    ///
    /// --self (or this terminal's own session id): cycle your own context in place, as
    /// your last action. It returns at once; a detached waiter clears this Claude once
    /// its turn has ended (or it only waits on background subagents), its log has been
    /// quiet a moment, nobody is typing and no question or /btw is open (30 min at most,
    /// else nothing is typed), saves the pane's history first, then has the new
    /// conversation read the handoff. Background tasks and subagents keep running. A
    /// prompt, message or report that comes after the request delays the clear until
    /// that turn is over (a person's, until no person has written for 30 s after the
    /// reply), and what came in goes to a private file beside the pane's
    /// history, which the prompt has the new conversation read after the handoff.
    /// `--prompt TEXT` types TEXT instead of the handoff prompt (a `/goal …` line,
    /// typed as given). `--self --status` says how it
    /// went, `--self --cancel` withdraws it (too late once /clear is typed).
    Clear {
        #[arg(required_unless_present = "own")]
        id: Option<String>,
        /// Clear this terminal's own Claude once its turn is over (with --handoff).
        #[arg(long = "self", conflicts_with_all = ["id", "discard", "dry_run", "device"])]
        own: bool,
        /// With --self: withdraw this session's waiting self-clear (nothing more is typed).
        #[arg(long, requires = "own", conflicts_with_all = ["handoff", "status"])]
        cancel: bool,
        /// Print the session's self-clear record (with --self, or of session ID) as JSON.
        /// (A local record: it refuses --device.)
        #[arg(long, conflicts_with_all = ["handoff", "discard", "dry_run", "device"])]
        status: bool,
        /// The handoff file it continues from (must exist and hold something).
        #[arg(long, required_unless_present_any = ["discard", "cancel", "status"])]
        handoff: Option<String>,
        /// Type this after the clear instead of the prompt to read the handoff (one line,
        /// as given: `--prompt "/goal Continue from the handoff at FILE. COND"`). Unless it
        /// starts with `/`, a self-clear adds where the old transcript is, and what came
        /// in meanwhile (else a line in the handoff file says it).
        #[arg(long, requires = "handoff")]
        prompt: Option<String>,
        /// Clear without a handoff, losing its context.
        #[arg(long, conflicts_with = "handoff")]
        discard: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(short, long)]
        device: Option<String>,
    },
    /// (Started by `cx clear --self`: waits for the safe point, then clears.)
    #[command(hide = true)]
    ClearWait {
        id: String,
        token: String,
    },
    /// Compact an idle agent's conversation (optionally with what to focus on) and wait
    /// until it is done. A Claude whose turn is over while background subagents run counts
    /// as idle; then the wait ends with the compact (`"state":"background"`), not with
    /// them. A Claude compact that took no effect exits 1 (`failed`: no summary;
    /// `interrupted`: nothing logged); `compacted`: done, a turn running after it. Yours,
    /// or a named worker (-n) any of your terminals started.
    Compact {
        id: String,
        focus: Vec<String>,
        #[arg(long, default_value_t = 900)]
        timeout: u64,
        #[arg(long)]
        dry_run: bool,
        #[arg(short, long)]
        device: Option<String>,
    },
    /// Have an idle agent write a handoff document; prints its path once written.
    Handoff {
        id: String,
        /// Where (default: a new file in the temp folder).
        #[arg(long)]
        out: Option<String>,
        #[arg(long, default_value_t = 900)]
        timeout: u64,
        #[arg(long)]
        dry_run: bool,
        #[arg(short, long)]
        device: Option<String>,
    },
    /// Continue an idle agent you started with --detach on another device: it writes a
    /// handoff, the handoff (and any --sync folders) go there, the same agent starts
    /// there from it, and only then the old one stops. Prints one JSON line per step.
    Move {
        id: String,
        /// The device to continue on.
        #[arg(short = 't', long = "to")]
        to: String,
        /// Its folder there (default: the same path, `~/…` when it is under your home).
        #[arg(long)]
        dir: Option<String>,
        /// Also sync this folder or file there first (repeatable; relative to its folder).
        #[arg(long)]
        sync: Vec<String>,
        #[arg(long, default_value_t = 900)]
        timeout: u64,
        /// The device it runs on now, when not this one.
        #[arg(short, long)]
        device: Option<String>,
    },
    /// Make a folder on one device a copy of a folder on another, sending only what
    /// changed (rsync over cx's SSH connection; both ends need rsync). One side is
    /// DEVICE:PATH, e.g. `cx sync ~/crane/Library odyssey:~/crane/Library`.
    Sync {
        src: String,
        dst: String,
        /// Delete files in DST that are not in SRC.
        #[arg(long)]
        delete: bool,
        /// Leave out paths matching this rsync pattern (repeatable), e.g. Temp/.
        #[arg(long)]
        exclude: Vec<String>,
        /// Show what would change without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// The cx-orchestrate skill for Claude Code: `install` writes it to ~/.claude/skills.
    Skill {
        #[command(subcommand)]
        command: SkillCmd,
    },
    /// End the cx session this terminal runs in, once it handed off with --replace:
    /// how an agent ends itself after watching its successor (cx never ends it). Refused
    /// while its Claude shows background shells, tasks or subagents, which would end too.
    Exit {
        /// End it even so, with its background work.
        #[arg(long)]
        force: bool,
        /// (The stop itself, from outside the session's process tree.)
        #[arg(long, hide = true)]
        now: bool,
    },
    /// Stop a session by id or name: CX-managed, adopted, or an agent terminal outside CX.
    /// One this terminal started is found on its own device without -d; an id or name
    /// that names more than one session is refused, with each listed. A `cx-…` or
    /// `ext-…` argument is an id only, never a name.
    Kill {
        session: String,
        #[arg(short, long)]
        device: Option<String>,
        /// Skip the confirmation.
        #[arg(short, long)]
        yes: bool,
    },
    /// Move an agent terminal started outside CX into CX and attach (by pid or tty;
    /// none: choose from a list).
    Adopt {
        terminal: Option<String>,
        #[arg(short, long)]
        device: Option<String>,
        /// When the session ends or you detach, return to the shell instead of cx.
        #[arg(long)]
        no_ui: bool,
    },
    LaunchShell {
        shell: String,
        #[arg(long)]
        device: Option<String>,
    },
    /// Past agent sessions (Claude, Codex, Antigravity; started in cx or not) on this and
    /// every enrolled device, best match first, each with the command that resumes it.
    History(history::HistoryArgs),
    /// The sessions as a JSON array (each with `launched_by`: who started it with
    /// --detach, or null).
    Sessions {
        #[arg(long)]
        device: Option<String>,
        /// JSON (as without it).
        #[arg(long)]
        json: bool,
    },
    New {
        #[arg(long)]
        device: Option<String>,
        #[arg(long, default_value = "shell")]
        provider: String,
        #[arg(long)]
        directory: String,
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        name: Option<String>,
        /// Bypass agent approvals (and Codex sandbox) for this new session.
        #[arg(long)]
        yolo: bool,
    },
    Attach {
        id: String,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        observe: bool,
        /// When the session ends or you detach, return to the shell instead of cx.
        #[arg(long)]
        no_ui: bool,
    },
    Files {
        path: String,
        #[arg(long)]
        device: Option<String>,
    },
    Network {
        #[arg(long)]
        device: Option<String>,
    },
    Copy {
        source: String,
        destination: String,
        #[arg(long)]
        source_device: Option<String>,
        /// Full container ID on the source device.
        #[arg(long)]
        source_container: Option<String>,
        #[arg(long)]
        destination_device: Option<String>,
        /// Full container ID on the destination device.
        #[arg(long)]
        destination_container: Option<String>,
        #[arg(
            long,
            help = "Move source after verified copy; atomic on the same filesystem"
        )]
        cut: bool,
        #[arg(long, default_value = "rename")]
        conflict: String,
        #[arg(long)]
        key: Option<String>,
    },
    Jobs,
    Cancel {
        key: String,
    },
    #[command(hide = true)]
    TransferWorker {
        spec: String,
    },
    #[command(hide = true)]
    Helper,
    /// The device-side watcher that answers an agent's folder-trust question.
    #[command(hide = true)]
    TrustAnswer {
        payload: String,
    },
    #[command(hide = true)]
    ContainerRun {
        payload: String,
    },
    #[command(hide = true)]
    ContainerShell {
        payload: String,
    },
    #[command(hide = true)]
    ContainerHelper,
    #[command(hide = true)]
    ContainerProcessStop {
        id: String,
    },
    #[command(hide = true)]
    ContainerWheelOwner {
        id: String,
    },
    /// Inspect Docker/devcontainer entries on an enrolled device.
    Containers {
        #[arg(long)]
        device: Option<String>,
    },
    /// Observe installed session profiles for the exact container user and folder.
    ContainerProviders {
        id: String,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        directory: Option<String>,
    },
    /// Start a persistent shell or agent inside a selected container.
    ContainerNew {
        id: String,
        /// Open the provider's native conversation picker; never select latest.
        #[arg(long)]
        resume: bool,
        #[arg(long)]
        device: Option<String>,
        #[arg(long, default_value = "shell")]
        provider: String,
        #[arg(long)]
        yolo: bool,
        #[arg(long)]
        directory: Option<String>,
    },
    /// Start a workspace through its Dev Containers configuration and lifecycle hooks.
    DevcontainerUp {
        workspace: String,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Recreate a devcontainer using its host workspace configuration.
    DevcontainerRebuild {
        id: String,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    ContainerStart {
        id: String,
        #[arg(long)]
        device: Option<String>,
    },
    ContainerStop {
        id: String,
        #[arg(long)]
        device: Option<String>,
    },
    /// Explicitly opt a non-devcontainer into terminal/files/lifecycle access.
    ContainerAccess {
        id: String,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        disable: bool,
    },
    ContainerFiles {
        id: String,
        #[arg(long)]
        device: Option<String>,
        #[arg(long, default_value = "/")]
        path: String,
        #[arg(long)]
        preview: bool,
    },
    #[command(hide = true)]
    NativeAttachChecked {
        payload: String,
    },
    #[command(hide = true)]
    NativeAttachCheck {
        payload: String,
        server_pid: u32,
        session_id: String,
        created: String,
    },
    #[command(hide = true)]
    NativeAttach {
        #[arg(long)]
        external: bool,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand)]
enum DeviceCommand {
    /// Change the enrolled SSH alias or user@host without changing identity or posture.
    Edit { name: String, target: String },
    /// Remove an enrolled device from this viewer.
    Remove { name: String },
    /// Reconcile automatic SSH setup and enrollment for core devices.
    Sync,
    /// Verify reverse SSH and enroll this device on the remote helper.
    Pair {
        name: String,
        #[arg(long)]
        return_target: String,
    },
    /// Promote an enrolled device to the core network posture.
    Promote { name: String },
    /// Demote an enrolled device to viewer-to-device access.
    Demote { name: String },
    /// Set whether refreshes should expect this device to be online.
    Availability {
        name: String,
        #[arg(value_enum)]
        state: AvailabilityState,
    },
    /// Show the effective access and availability policy for a device.
    Policy { name: String },
    /// Manage the guarded ptrace relay that moves outside terminals into CX.
    Ptrace {
        name: String,
        #[arg(value_enum)]
        action: PtraceAction,
        /// Locally built cx-reptyr instead of the signed release artifact.
        #[arg(long)]
        binary: Option<std::path::PathBuf>,
    },
}

#[derive(Subcommand)]
enum EdgeCommand {
    /// Show intended, enforced and observed access for each edge and direction.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Preview, then apply, a policy for FROM -> TO (one-way and none also set TO -> FROM).
    Set {
        from: String,
        to: String,
        #[arg(value_enum)]
        policy: edges::Policy,
        #[arg(long)]
        dry_run: bool,
        /// Apply without the interactive confirmation.
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum PtraceAction {
    /// Install the user-local relay so moves work through one sudo prompt each.
    Install,
    /// Remove the user-local relay.
    Uninstall,
    /// Grant cap_sys_ptrace to a root-owned relay so moves need no prompt.
    Enable,
    /// Remove the privileged capability relay.
    Disable,
    Status,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum AvailabilityState {
    Up,
    Down,
}
fn info() -> Result<serde_json::Value> {
    let d = store::local_device();
    let machine = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
    // Debug builds only: loopback fixtures run a second identity on this machine.
    #[cfg(debug_assertions)]
    let machine = std::env::var("CX_JOIN_MACHINE_ID")
        .ok()
        .filter(|m| !m.is_empty())
        .unwrap_or(machine);
    let mut caps = Vec::new();
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    for tool in ["tmux"] {
        let local = home.join(".local/bin").join(tool);
        let path = if local.is_file() {
            local
        } else {
            std::path::PathBuf::from("/usr/bin").join(tool)
        };
        use std::os::unix::fs::PermissionsExt;
        if path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        {
            caps.push(tool)
        }
    }
    caps.extend(sessions::available_providers()?);
    caps.push("native-command-v1");
    caps.push("session-attach-checked-v1");
    caps.push("stop-session-v1");
    caps.push("stop-agent-session-v1");
    caps.push("stop-external-v1");
    caps.push("session-yolo-v1");
    caps.push("containers-v1");
    caps.push("container-agents-v1");
    caps.push("session-preview-v1");
    caps.push("live-session-pane-v1");
    caps.push("watch-v1");
    caps.push("container-transfers-v1");
    caps.push("devcontainer-rebuild-v1");
    caps.push("stable-update-v1");
    caps.push("pdf-pages-v1");
    caps.push("network-candidates-v1");
    caps.push("peer-enroll-v1");
    caps.push("peer-bootstrap-v1");
    caps.push("peer-authorize-v1");
    caps.push("adopt-session-v1");
    caps.push("metrics-v1");
    caps.push("recent-folders-v1");
    caps.push("transfer-follow-v1");
    caps.push("session-rename-v1");
    caps.push("volumes-v1");
    caps.push("symlink-v1");
    caps.push("agent-history-v1");
    caps.push("claude-accounts-v1");
    caps.push("launch-model-v1");
    caps.push("session-observe-v2");
    caps.push("session-log-v1");
    caps.push(succession::CAPABILITY);
    caps.push("pins-v1");
    caps.push(history::CAPABILITY);
    caps.push("resume-id-v1");
    caps.push(restore::CAPABILITY);
    if trust_answer::enabled() {
        caps.push(trust_answer::CAPABILITY);
    }
    let (claude_accounts, claude_account_default) = sessions::claude_accounts();
    // A relay that needs sudo can only move a terminal where a password prompt reaches
    // it: a viewer on this device. A helper reached over SSH has none, so a remote
    // viewer is offered the one-time cap_sys_ptrace install instead.
    let relay = adoption::reptyr().and_then(|r| {
        if r.privilege == adoption::Privilege::Sudo && auth::askpass_env().is_none() {
            Err(format!(
                "{} needs cx-reptyr with cap_sys_ptrace to move terminals from another \
                 device: install it once with one sudo password",
                adoption::scope_note()
            ))
        } else {
            Ok(r)
        }
    });
    if relay.is_ok() {
        caps.push("adopt-reptyr-v1");
    }
    let (needs_sudo, unavailable) = match &relay {
        Ok(r) => (r.privilege == adoption::Privilege::Sudo, None),
        Err(e) => (false, Some(e.as_str())),
    };
    Ok(
        serde_json::json!({"host":d.host,"account":d.account,"machine_id":machine.trim(),"capabilities":caps,"protocol":1,"persistent_channel":true,"version":env!("CARGO_PKG_VERSION"),"adoption_unavailable":unavailable,"adoption_needs_password":needs_sudo,"claude_accounts":claude_accounts,"claude_account_default":claude_account_default}),
    )
}
pub fn dispatch(op: Operation) -> Result<serde_json::Value> {
    match op {
        Operation::Info => info(),
        Operation::PeerEnroll {
            peer,
            replace_stale,
        } => peers::enroll(peer, replace_stale),
        Operation::PeerIdentity => peers::bootstrap_identity(),
        Operation::PeerConfigure {
            peer,
            host_key,
            client_key,
            authorize,
        } => peers::configure(&peer, &host_key, &client_key, authorize),
        Operation::PeerAuthorize {
            peer_id,
            client_key,
            authorize,
        } => peers::authorization(peer_id.as_deref(), client_key.as_deref(), authorize),
        Operation::Containers => containers::list(),
        Operation::ContainerInspect { id } => Ok(serde_json::to_value(containers::inspect(&id)?)?),
        Operation::DevcontainerUp { workspace } => containers::up(&workspace),
        Operation::DevcontainerRebuild { scope } => containers::rebuild(&scope),
        Operation::ContainerAccess {
            id,
            engine,
            enabled,
        } => containers::set_access(&id, &engine, enabled),
        Operation::ContainerLifecycle {
            id,
            engine,
            started_at,
            action,
        } => containers::lifecycle(&id, &engine, &started_at, &action),
        Operation::ContainerFiles { scope, operation } => containers::files(&scope, &operation),
        Operation::ContainerFileAction { scope, operation } => {
            containers::file_action(&scope, &operation)
        }
        Operation::ContainerProviders { scope } => containers::providers(&scope),
        Operation::ContainerAgentCreate {
            scope,
            mut request,
            yolo,
        } => {
            anyhow::ensure!(
                model::agent(&request.provider).is_some_and(|a| a.container),
                "container agent profile required"
            );
            request.resume_pick = request.resume;
            Ok(serde_json::to_value(sessions::create_container(
                &request, &scope, yolo,
            )?)?)
        }
        Operation::ContainerCreate {
            scope,
            request,
            yolo,
        } => {
            anyhow::ensure!(
                !request.resume,
                "container resume requires container_agent_create; update the submitting helper"
            );
            Ok(serde_json::to_value(sessions::create_container(
                &request, &scope, yolo,
            )?)?)
        }
        Operation::SetLaunchShell { shell } => sessions::set_launch_shell(&shell),
        Operation::TransferReachability { destination } => {
            transport::request(&destination, Operation::Info)
        }
        Operation::Transfer(spec) => {
            anyhow::ensure!(
                spec.source_container.is_none() && spec.destination_container.is_none(),
                "Container transfer requires scoped_transfer; update the submitting CX helper"
            );
            transfers::start(&spec)
        }
        Operation::ScopedTransfer(spec) => transfers::start(&spec),
        Operation::TransferJobs => transfers::jobs(),
        Operation::TransferCancel { key } => transfers::cancel(&key),
        Operation::TransferRetry { key } => transfers::retry(&key),
        Operation::SessionPreview {
            ref session,
            scrollback,
            history_start,
        } => sessions::preview(session, scrollback, history_start),
        Operation::SessionPaneInput {
            ref session,
            ref pane_id,
            ref hex,
            typing,
            ref sent,
        } => {
            let at = transport::now();
            let done = sessions::session_pane_input(session, pane_id, hex, typing)?;
            if let Some(text) = typed::entry(sent.as_deref(), typing, hex) {
                let _ = typed::record(&session.id, text, at);
            }
            Ok(done)
        }
        Operation::Sessions => Ok(serde_json::to_value(sessions::list()?)?),
        Operation::PinSet {
            ref session,
            pinned,
            pinned_at,
        } => pins::set(session, pinned, pinned_at, sessions::list),
        // Wrapped: a bare `null` result reads as an empty response on the wire.
        Operation::SessionObserve { id } => {
            Ok(serde_json::json!({"session": sessions::observe(&id)?}))
        }
        Operation::SessionLog {
            ref id,
            ref since,
            limit,
        } => session_log::read(id, since.as_deref(), limit),
        // In-process (this host): events go straight to the viewer's sink.
        Operation::Watch { sessions, pane } => sessions::watch(
            sessions,
            pane,
            std::sync::Arc::new(|event| {
                transport::deliver_event(None, event);
                true
            }),
        ),
        Operation::RestoreList => Ok(serde_json::to_value(restore::list()?)?),
        Operation::RestoreSession { ref id } => restore::restore(id),
        Operation::RestoreDismiss {
            ref ids,
            undo: true,
        } => Ok(serde_json::json!({"back": restore::undo(ids)?})),
        Operation::RestoreDismiss { ref ids, .. } => {
            Ok(serde_json::json!({"dismissed": restore::dismiss(ids)?}))
        }
        Operation::ExternalSessions => Ok(serde_json::to_value(sessions::external_list()?)?),
        Operation::RecentFolders => Ok(serde_json::to_value(files::recent_folders())?),
        Operation::History { query, limit, all } => history::handle(&query, limit, all),
        Operation::AgentHistory { provider, dirs } => Ok(serde_json::to_value(
            sessions::agent_history(&provider, &dirs)?,
        )?),
        Operation::AdoptSession {
            ref id,
            ref origin,
            ref boot_id,
        } => Ok(serde_json::to_value(sessions::adopt(id, origin, boot_id)?)?),
        Operation::StopExternal {
            ref id,
            ref origin,
            ref boot_id,
        } => sessions::stop_external(id, origin, boot_id),
        Operation::Create(ref c) => Ok(serde_json::to_value(sessions::create(c)?)?),
        Operation::CreateYolo(ref c) => Ok(serde_json::to_value(sessions::create_yolo(c)?)?),
        Operation::StopAgentSession {
            id,
            pid,
            started,
            boot_id,
            provider,
            all_panes,
        } => sessions::stop_agent(&id, pid, &started, &boot_id, &provider, all_panes),
        Operation::StopSession {
            ref id,
            pid,
            ref started,
            ref boot_id,
            all_panes,
        } => sessions::stop_shell(id, pid, started, boot_id, all_panes),
        Operation::RenameSession {
            ref id,
            pid,
            ref started,
            ref boot_id,
            ref name,
        } => sessions::rename_session(id, pid, started, boot_id, name.as_deref()),
        Operation::SessionSucceeds {
            ref id,
            pid,
            ref started,
            ref boot_id,
            ref replaces,
            generation,
            ref name_from,
        } => sessions::mark_succession(
            id,
            pid,
            started,
            boot_id,
            replaces,
            generation,
            name_from.as_ref(),
        ),
        Operation::CommandPanel {
            ref request,
            cols,
            rows,
        } => sessions::command_panel(request, cols, rows),
        Operation::CapturePane { ref id, cols, rows } => sessions::capture_pane(id, cols, rows),
        Operation::PaneInput { ref id, ref hex } => sessions::pane_input(id, hex),
        Operation::PaneClose { ref id } => sessions::pane_close(id),
        Operation::Network => network::observe(),
        Operation::Metrics => Ok(metrics::read_all()),
        Operation::Volumes => volumes::list(),
        Operation::Mount { device, mount } => volumes::mount(&device, mount),
        Operation::NetworkCandidates => network::candidates(),
        Operation::ProbeCandidate { address, interface } => {
            network::probe_candidate(&address, interface.as_deref())
        }
        Operation::Copy {
            source,
            destination,
            conflict,
            key,
        } => transfers::start(&TransferSpec {
            source_container: None,
            destination_container: None,
            source: store::local_device(),
            source_path: source,
            destination: store::local_device(),
            destination_path: destination,
            cut: false,
            source_identity: None,
            conflict,
            key,
        }),
        Operation::Jobs => transfers::jobs(),
        Operation::Cancel { key } => transfers::cancel(&key),
        ref o => files::handle(o),
    }
}
fn helper() -> Result<()> {
    use std::io::BufRead;
    sessions::SERVING_HELPER.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut input = BufReader::new(std::io::stdin().lock());
    // Watch events are written from the watch thread; every frame takes the
    // stdout lock, so frames never interleave.
    let next_event = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
    loop {
        if input.fill_buf()?.is_empty() {
            return Ok(());
        }
        let req: Request = transport::read_frame(&mut input)?;
        let mut output = std::io::stdout().lock();
        let result = if req.version != 1 {
            Err(anyhow::anyhow!("unsupported helper protocol"))
        } else if let Operation::Watch { sessions, pane } = req.op {
            // Holding the lock until the reply is written keeps it ahead of events.
            let next_event = next_event.clone();
            sessions::watch(
                sessions,
                pane,
                std::sync::Arc::new(move |event| {
                    let id = next_event.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let frame = Response {
                        version: 1,
                        id: format!("evt:{id}"),
                        result: Some(event),
                        error: None,
                    };
                    transport::frame(&mut std::io::stdout().lock(), &frame).is_ok()
                }),
            )
        } else {
            drop(output);
            let result = dispatch(req.op);
            output = std::io::stdout().lock();
            result
        };
        let response = match result {
            Ok(v) => Response {
                version: 1,
                id: req.id,
                result: Some(v),
                error: None,
            },
            Err(e) => Response {
                version: 1,
                id: req.id,
                result: None,
                error: Some(format!("{e:#}")),
            },
        };
        transport::frame(&mut output, &response)?;
    }
}
pub(crate) fn device(name: Option<String>) -> Result<Device> {
    match name {
        Some(n) => {
            let d = enrolled_device(&n)?;
            edges::guard(&d)?;
            Ok(d)
        }
        None => Ok(store::local_device()),
    }
}

/// Install, remove or report the guarded relay on a device. Installation is an
/// explicit privileged step: one sudo prompt on that device, never automatic.
pub(crate) fn device_ptrace(
    name: &str,
    action: PtraceAction,
    binary: Option<std::path::PathBuf>,
) -> Result<serde_json::Value> {
    let device = if name == "local" {
        store::local_device()
    } else {
        device(Some(name.to_owned()))?
    };
    let label = device.name.clone();
    let status = |device: &Device| -> Result<serde_json::Value> {
        let info = transport::request(device, Operation::Info)?;
        let enabled = info["capabilities"]
            .as_array()
            .is_some_and(|c| c.iter().any(|c| c == "adopt-reptyr-v1"));
        Ok(serde_json::json!({
            "device": label,
            "adoption": if !enabled {
                "unavailable"
            } else if info["adoption_needs_password"] == serde_json::json!(true) {
                "enabled (asks for a password per move)"
            } else {
                "enabled (no prompt)"
            },
            "reason": info["adoption_unavailable"],
        }))
    };
    let script = include_str!("../scripts/enable-ptrace.sh");
    let sudo = |args: &[&str]| -> Result<()> {
        let quoted: Vec<String> = args.iter().map(|a| sessions::quote(a)).collect();
        let command = format!(
            "sudo sh -c {} sh {}",
            sessions::quote(script),
            quoted.join(" ")
        );
        let ok = if device.target.is_some() {
            let routed = edges::interactive_ssh(&device)?;
            let mut c = Command::new("ssh");
            c.arg("-tt").args(routed.get_args()).arg(command);
            c.status()?.success()
        } else {
            Command::new("sh")
                .arg("-c")
                .arg(command)
                .status()?
                .success()
        };
        anyhow::ensure!(
            ok,
            "privileged step failed or was cancelled; nothing else changed"
        );
        Ok(())
    };
    // Verified relay bytes for this device's architecture.
    let relay_bytes = |device: &Device| -> Result<Vec<u8>> {
        let arch = match &device.target {
            None => std::env::consts::ARCH.to_string(),
            Some(target) => {
                let mut c = transport::ssh(target, true)?;
                c.arg("uname -sm");
                let out = enrollment_command(c, None)?;
                match String::from_utf8_lossy(&out.stdout).trim() {
                    "Linux x86_64" => "x86_64".into(),
                    "Linux aarch64" => "aarch64".into(),
                    _ => bail!("cx-reptyr supports Linux x86_64 and ARM64 only"),
                }
            }
        };
        match &binary {
            Some(path) => Ok(std::fs::read(path)?),
            None => Ok(std::fs::read(
                update::obtain_reptyr_binary(&arch, env!("CARGO_PKG_VERSION"))?.path(),
            )?),
        }
    };
    match action {
        PtraceAction::Status => status(&device),
        PtraceAction::Uninstall => {
            if let Some(target) = &device.target {
                let mut c = transport::ssh(target, true)?;
                c.arg("rm -f \"$HOME/.local/bin/cx-reptyr\"");
                enrollment_command(c, None)?;
            } else {
                let _ = std::fs::remove_file(
                    std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                        .join(".local/bin/cx-reptyr"),
                );
            }
            status(&device)
        }
        PtraceAction::Install => {
            // Unprivileged: the relay only becomes capable when run through sudo
            // per move. Verify the exact version where it is installed.
            let bytes = relay_bytes(&device)?;
            if let Some(target) = &device.target {
                let mut c = transport::ssh(target, true)?;
                c.arg("set -eu; umask 077; d=\"$HOME/.local/bin\"; mkdir -p \"$d\"; f=\"$d/cx-reptyr\"; cat > \"$f.new\"; chmod 755 \"$f.new\"; \"$f.new\" -v; mv -f \"$f.new\" \"$f\"")
                    .stdin(Stdio::piped());
                let out = enrollment_command(c, Some(bytes))?;
                anyhow::ensure!(
                    out.status.success()
                        && String::from_utf8_lossy(&out.stdout).trim() == adoption::REPTYR_VERSION,
                    "cx-reptyr did not verify on {label}; nothing installed"
                );
            } else {
                use std::os::unix::fs::OpenOptionsExt;
                let dir = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                    .join(".local/bin");
                std::fs::create_dir_all(&dir)?;
                let staged = dir.join("cx-reptyr.new");
                let _ = std::fs::remove_file(&staged);
                let mut f = std::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o755)
                    .open(&staged)?;
                std::io::Write::write_all(&mut f, &bytes)?;
                f.sync_all()?;
                drop(f);
                let out = Command::new(&staged)
                    .arg("-v")
                    .stdin(Stdio::null())
                    .output()?;
                anyhow::ensure!(
                    String::from_utf8_lossy(&out.stdout).trim() == adoption::REPTYR_VERSION,
                    "cx-reptyr version mismatch; nothing installed"
                );
                std::fs::rename(&staged, dir.join("cx-reptyr"))?;
            }
            status(&device)
        }
        PtraceAction::Disable => {
            sudo(&["disable"])?;
            status(&device)
        }
        PtraceAction::Enable => {
            let bytes = relay_bytes(&device)?;
            use sha2::Digest;
            let sha = format!("{:x}", sha2::Sha256::digest(&bytes));
            // Stage as the user and verify the exact version there, never as root.
            let stage = if device.target.is_none() {
                use std::os::unix::fs::OpenOptionsExt;
                let tools = store::ensure()?.join("tools");
                std::fs::create_dir_all(&tools)?;
                let stage = tools.join("cx-reptyr.stage");
                let _ = std::fs::remove_file(&stage);
                let mut f = std::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o700)
                    .open(&stage)?;
                std::io::Write::write_all(&mut f, &bytes)?;
                f.sync_all()?;
                drop(f);
                let out = Command::new(&stage)
                    .arg("-v")
                    .stdin(Stdio::null())
                    .output()?;
                anyhow::ensure!(
                    String::from_utf8_lossy(&out.stdout).trim() == adoption::REPTYR_VERSION,
                    "cx-reptyr version mismatch; nothing installed"
                );
                stage
                    .to_str()
                    .context("state path is not UTF-8")?
                    .to_string()
            } else {
                let mut c = transport::ssh(device.target.as_deref().unwrap(), true)?;
                c.arg("set -eu; umask 077; d=\"${XDG_STATE_HOME:-$HOME/.local/state}/cx/tools\"; mkdir -p \"$d\"; f=\"$d/cx-reptyr.stage\"; rm -f \"$f\"; cat > \"$f\"; chmod 700 \"$f\"; printf '%s\\n' \"$f\"; \"$f\" -v")
                    .stdin(Stdio::piped());
                let out = enrollment_command(c, Some(bytes))?;
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                let mut lines = text.lines();
                let stage = lines.next().unwrap_or_default().to_string();
                anyhow::ensure!(
                    out.status.success() && lines.next() == Some(adoption::REPTYR_VERSION),
                    "cx-reptyr did not verify on {label}; nothing installed"
                );
                stage
            };
            eprintln!(
                "Installing cx-reptyr on {label} with cap_sys_ptrace. It moves terminals into CX \
                 only for processes fully owned by the user who runs it. Any program running as \
                 you on {label} could use it to take over your other terminals. Undo with: \
                 cx device ptrace {name} disable"
            );
            sudo(&["enable", &stage, &sha])?;
            status(&device)
        }
    }
}

fn edge_cli(command: EdgeCommand) -> Result<()> {
    match command {
        EdgeCommand::List { json } => {
            let graph = edges::graph()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&graph)?);
            } else {
                print!("{}", edges::render_list(&graph));
            }
        }
        EdgeCommand::Set {
            from,
            to,
            policy,
            dry_run,
            yes,
            json,
        } => {
            let plan = edges::plan(edges::Change {
                from: edges::resolve(&from)?,
                to: edges::resolve(&to)?,
                policy,
            })?;
            if dry_run {
                if json {
                    println!("{}", serde_json::to_string_pretty(&plan)?);
                } else {
                    print!("{}", edges::render_plan(&plan));
                }
                return Ok(());
            }
            if !yes {
                use std::io::IsTerminal;
                anyhow::ensure!(
                    std::io::stdin().is_terminal(),
                    "confirmation required: rerun with --yes, or preview with --dry-run"
                );
                eprint!("{}Apply? [y/N] ", edges::render_plan(&plan));
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if !matches!(answer.trim(), "y" | "Y" | "yes") {
                    bail!("not applied");
                }
            }
            let applied = edges::apply(&plan)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&applied)?);
            } else {
                print!("{}", edges::render_applied(&plan, &applied));
            }
            anyhow::ensure!(
                applied.enforced,
                "policy saved, but enforcement is incomplete; see the failed steps"
            );
        }
    }
    Ok(())
}
/// Local management lookup without the edge guard; callers that open SSH
/// (pairing, core sync) check edge policy themselves.
fn enrolled_device(name: &str) -> Result<Device> {
    store::find_device(store::devices()?.iter(), name)?.context("device not enrolled; use cx add")
}

fn device_policy_report(name: &str) -> Result<serde_json::Value> {
    let device = enrolled_device(name)?;
    let policy = store::policy(&device)?;
    Ok(serde_json::json!({
        "id": device.id,
        "name": device.name,
        "target": device.target,
        "access": policy.access,
        "availability": policy.availability,
    }))
}
/// What an enrollment did, for the UI to say (`cx add` prints it itself).
#[derive(Clone, Debug, Default)]
struct Enrolled {
    one_way: bool,
    /// What the installer changed on the device, and what is left to do there.
    notes: Vec<String>,
}
fn add_via(target: &str, via: Option<&Device>, one_way: bool) -> Result<Enrolled> {
    add_via_mode(target, via, true, one_way)
}
fn add_via_mode(
    target: &str,
    via: Option<&Device>,
    minimal: bool,
    one_way: bool,
) -> Result<Enrolled> {
    if !transport::valid_target(target) {
        bail!("invalid SSH target")
    };
    // The name stays the target: the gateway resolves it per connect, so a DHCP change needs no re-enroll.
    let mut target = target.to_string();
    if let Some(gateway) = via {
        if target
            .rsplit_once('@')
            .is_some_and(|(_, host)| host.parse::<std::net::IpAddr>().is_err())
        {
            let candidates = transport::request(gateway, Operation::NetworkCandidates)?;
            target = check_candidate(&target, &candidates)?;
        }
    }
    let target = target.as_str();
    let _maintenance = update::maintenance_lock()?;
    let previous = store::route(target)?;
    let next = if let Some(via) = via {
        store::route_via(target, via)?
    } else {
        previous.clone()
    };
    anyhow::ensure!(
        previous == next || !store::devices()?.iter().any(|d| d.target.as_deref() == Some(target)),
        "This target is already enrolled through another route. Use distinct SSH aliases for devices on overlapping networks; the existing device was not changed."
    );
    edges::check_route(target, &next)?;
    store::set_route(target, &next)?;
    let result = enroll_target(target, minimal, one_way);
    if result.is_err() {
        store::set_route(target, &previous)?;
    }
    result
}
// A name is a routing hint on the selected observer, not SSH identity evidence.
// Reject names that match several devices. A matched name becomes the observed hostname, since
// only `*.local` resolves on the gateway; an unseen name is kept as given.
fn check_candidate(target: &str, snapshot: &serde_json::Value) -> Result<String> {
    let Some((account, host)) = target.rsplit_once('@') else {
        return Ok(target.into());
    };
    let normalized = |name: &str| {
        name.trim_end_matches('.')
            .trim_end_matches(".local")
            .to_ascii_lowercase()
    };
    let Some(rows) = snapshot["candidates"].as_array() else {
        return Ok(target.into());
    };
    let named: Vec<_> = rows
        .iter()
        .filter(|row| {
            row["hostname"]
                .as_str()
                .is_some_and(|name| normalized(name) == normalized(host))
        })
        .collect();
    let mut matches: Vec<_> = named
        .iter()
        .filter_map(|row| {
            let address = row["address"].as_str()?.parse::<std::net::IpAddr>().ok()?;
            if matches!(address, std::net::IpAddr::V6(ip) if ip.is_unicast_link_local()) {
                return None;
            }
            Some((address, row["lladdr"].as_str()))
        })
        .collect();
    matches.sort_by_key(|(ip, _)| (!ip.is_ipv4(), *ip));
    matches.dedup_by_key(|(ip, _)| *ip);
    if matches.len() > 1 {
        let mac = matches[0].1;
        anyhow::ensure!(mac.is_some() && matches.iter().all(|(_, other)| *other == mac),
            "This hostname matches multiple devices. Select its address under the gateway in Network.");
    }
    Ok(
        match named.first().and_then(|row| row["hostname"].as_str()) {
            Some(name) => format!("{account}@{}", name.trim_end_matches('.')),
            None => target.into(),
        },
    )
}
#[cfg(test)]
mod robot_target_tests {
    use super::*;
    #[test]
    fn observer_names_stay_names_but_ambiguous_devices_are_rejected() {
        let mut rows = serde_json::json!({"candidates":[
            {"hostname":"bramble-arm-node.local","address":"192.168.0.152","lladdr":"same"},
            {"hostname":"bramble-arm-node.local","address":"192.168.0.147","lladdr":"same"}
        ]});
        for given in ["robot@bramble-arm-node.local", "robot@bramble-arm-node"] {
            assert_eq!(
                check_candidate(given, &rows).unwrap(),
                "robot@bramble-arm-node.local"
            );
        }
        rows["candidates"][1]["lladdr"] = serde_json::json!("different");
        assert!(check_candidate("robot@bramble-arm-node.local", &rows).is_err());
        assert_eq!(
            check_candidate("robot@unknown", &rows).unwrap(),
            "robot@unknown"
        );
    }
}
/// Why an enrollment step failed: the script's own reason, else ssh's last words when ssh
/// itself failed (exit 255), else the exit status.
fn enrollment_failure(out: &std::process::Output) -> String {
    if let Some(reason) = transport::installer_words(&out.stderr).1 {
        return reason;
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let last = text.lines().rev().find(|line| !line.trim().is_empty());
    match (out.status.code(), last) {
        (Some(255), Some(line)) => transport::plain_line(line, 200),
        (Some(255), None) => "the SSH connection failed or closed".into(),
        (Some(code), _) => format!("it stopped with exit status {code} and gave no reason"),
        (None, _) => "it was stopped by a signal".into(),
    }
}
// Bound enrollment I/O even if a remote host stops consuming the binary.
// A child that failed is returned with its status and stderr, whatever became of the input:
// an installer that refuses leaves the binary unread, and that broken pipe is not the reason.
fn enrollment_command(
    mut command: Command,
    bytes: Option<Vec<u8>>,
) -> Result<std::process::Output> {
    use std::{
        io::Read,
        os::unix::process::CommandExt,
        thread,
        time::{Duration, Instant},
    };
    if bytes.is_none() {
        command.stdin(Stdio::null());
    }
    command
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    // The reader keeps the first 64 KiB and drains the rest. It is never joined: an SSH
    // master the command left behind may hold the pipe open.
    let errors = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (errors_done, errors_read) = std::sync::mpsc::channel::<()>();
    {
        let mut stderr = child.stderr.take().context("enrollment errors")?;
        let errors = errors.clone();
        thread::spawn(move || {
            let _done = errors_done;
            let mut buffer = [0; 4096];
            while let Ok(n @ 1..) = stderr.read(&mut buffer) {
                if let Ok(mut kept) = errors.lock() {
                    let room = 65536usize.saturating_sub(kept.len());
                    kept.extend_from_slice(&buffer[..n.min(room)]);
                }
            }
        });
    }
    let mut stdout = child.stdout.take().context("enrollment output")?;
    let reader = thread::spawn(move || {
        let mut output = Vec::new();
        let _ = stdout.by_ref().take(65536).read_to_end(&mut output);
        output
    });
    let writer = bytes.map(|bytes| {
        let mut input = child.stdin.take().expect("installer input");
        thread::spawn(move || input.write_all(&bytes))
    });
    let started = Instant::now();
    let status = loop {
        if auth::cancelled() || started.elapsed() > Duration::from_secs(300) {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            bail!("Enrollment cancelled or timed out; host keys are only accepted with explicit approval");
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
        thread::sleep(Duration::from_millis(25));
    };
    // Descendants must release stdin/stdout before joining either I/O thread.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    if let Some(writer) = writer {
        let written = writer
            .join()
            .map_err(|_| anyhow::anyhow!("installer input failed"))?;
        if status.success() {
            written.context("the installer ended before it read the whole cx binary")?;
        }
    }
    let stdout = reader
        .join()
        .map_err(|_| anyhow::anyhow!("enrollment output failed"))?;
    // (Ends at once when the pipe closed; the channel carries nothing.)
    let _ = errors_read.recv_timeout(Duration::from_secs(1));
    let stderr = errors.lock().map(|kept| kept.clone()).unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn enroll_target(target: &str, _minimal: bool, one_way: bool) -> Result<Enrolled> {
    let mut c = transport::ssh(target, true)?;
    c.arg("uname -sm; id -un");
    let out = enrollment_command(c, None)?;
    if !out.status.success() {
        bail!(
            "SSH access failed: {}. Check that this works first: ssh {target}",
            enrollment_failure(&out).trim_end_matches('.')
        )
    };
    let facts = String::from_utf8(out.stdout)?;
    let lines: Vec<_> = facts.lines().collect();
    let remote_arch = lines
        .iter()
        .find_map(|line| match *line {
            "Linux x86_64" => Some("x86_64"),
            "Linux aarch64" => Some("aarch64"),
            _ => None,
        })
        .context("Execution hosts currently require Linux x86_64 or ARM64")?;
    // Foreign executables are verified against the release key, never run here.
    // Keep the stage handle alive until the remote installer finishes.
    let enrollment = if remote_arch != std::env::consts::ARCH {
        Some(update::obtain_enrollment_binary(remote_arch)?)
    } else {
        None
    };
    let binary = if let Some(artifact) = &enrollment {
        artifact.path()
    } else {
        self_exe()?
    };
    let bytes = std::fs::read(binary)?;
    let mut c = transport::ssh(target, true)?;
    let script = include_str!("../scripts/enroll-helper.sh").replace('\'', "'\"'\"'");
    c.arg(format!("CX_ENROLL_MINIMAL=1 sh -c '{script}'"))
        .stdin(Stdio::piped());
    let installed = enrollment_command(c, Some(bytes))?;
    if !installed.status.success() {
        bail!(
            "not installed on {target}: {}",
            enrollment_failure(&installed)
        )
    };
    let mut notes = transport::installer_words(&installed.stderr).0;
    // Existing system or user tmux is retained; provision only when absent.
    let mut probe = transport::ssh(target, true)?;
    probe.arg("PATH=\"$HOME/.local/bin:$PATH\"; export PATH; if command -v tmux >/dev/null 2>&1; then timeout 10 tmux -V; else exit 77; fi");
    let available = enrollment_command(probe, None)?;
    if available.status.code() == Some(77) {
        let version = enrollment
            .as_ref()
            .map(|a| a.version.as_str())
            .unwrap_or(env!("CARGO_PKG_VERSION"));
        let tool = update::obtain_tmux_binary(remote_arch, version).context(
            "Helper installed, but portable tmux is unavailable; retry adding this device",
        )?;
        let script = include_str!("../scripts/enroll-tmux.sh").replace('\'', "'\"'\"'");
        let mut install = transport::ssh(target, true)?;
        install
            .arg(format!("sh -c '{script}'"))
            .stdin(Stdio::piped());
        let installed = enrollment_command(install, Some(std::fs::read(tool.path())?))?;
        if !installed.status.success() {
            bail!(
                "Helper installed, but tmux installation failed; existing tools were preserved: {}. Then add this device again",
                enrollment_failure(&installed)
            )
        }
        notes.extend(transport::installer_words(&installed.stderr).0);
    } else if !available.status.success() || !available.stdout.starts_with(b"tmux ") {
        bail!("Helper installed, but the existing remote tmux could not run; repair it and retry adding this device")
    }
    let mut d = Device {
        id: target.into(),
        name: target.into(),
        target: Some(target.into()),
        account: String::new(),
        host: String::new(),
        status: "unknown".into(),
        observed_at: 0,
    };
    // Installation already chose the helper binary; verify without starting a redundant
    // background updater that could outlive this short enrollment command.
    let value = transport::probe_info(target)?;
    d.account = value["account"].as_str().unwrap_or("unknown").into();
    d.host = value["host"].as_str().unwrap_or(target).into();
    if target.contains('@') {
        d.name = d.host.clone();
    }
    d.id = format!(
        "{}:{}",
        value["machine_id"].as_str().unwrap_or(&d.host),
        d.account
    );
    // All of that is the device's own word, and it goes into files and commands from here on.
    store::plain_identity(&d).with_context(|| format!("{target} is not added"))?;
    anyhow::ensure!(
        d.id != peers::own_identity()?,
        "{target} is not added: it says it is this device itself. If it is a copy of this one's disk, give it its own /etc/machine-id"
    );
    d.status = "reachable".into();
    d.observed_at = transport::now();
    let asked = one_way;
    let recorded = record_enrolled(&d, one_way, same_as(&d)?.as_deref())?;
    d.name = recorded.name.clone();
    notes.extend(recorded.notes(&d));
    let (one_way, before) = (recorded.one_way, recorded.was_core);
    let cli = !auth::active();
    if cli {
        println!("Added {} · {}@{} · {}", d.name, d.account, d.host, {
            if one_way {
                "one-way"
            } else {
                "core (both ways)"
            }
        });
        for note in &notes {
            println!("  On {}: {note}", d.name);
        }
    }
    if one_way {
        if cli {
            println!("  You can log in to it; cx gives it no key to this device or your others.");
            if !asked {
                println!(
                    "  It was one-way before and stays so. For both ways: cx device promote {}",
                    d.name
                );
            }
        }
        // Added again without the option it only stays one-way: nothing is taken back then.
        if !asked {
            return Ok(Enrolled { one_way, notes });
        }
        // The device is saved: what fails from here on is said, not a failed enrollment.
        let left = peers::withdraw(&d, before.as_ref()).unwrap_or_else(|error| {
            vec![format!(
                "Its old keys could not be taken back: {}. Add it again with --one-way to retry.",
                transport::plain_line(&format!("{error:#}"), 200)
            )]
        });
        if cli {
            for line in &left {
                println!("  {line}");
            }
        }
        notes.extend(left);
        // Nothing to set up: core sync leaves a one-way device out.
        return Ok(Enrolled { one_way, notes });
    }
    if cli {
        println!(
            "  It and your other core devices can log in to each other, with keys cx sets up now."
        );
        // (Moved, it is one of the user's own, whose login that would take: `Recorded::notes`.)
        if recorded.moved_from.is_none() {
            println!("  If it is a robot or a shared machine, add it again with --one-way.");
        }
    }
    let setup = peers::sync();
    if cli {
        for line in peers::describe(&setup) {
            println!("  {line}");
        }
    }
    Ok(Enrolled { one_way, notes })
}
/// The record `d` would replace: the one with its id, else the one with its host name and
/// account (it was reinstalled), at the same address if there are several.
fn record_of(devices: &[Device], d: &Device) -> Option<usize> {
    let find = |same: &dyn Fn(&Device) -> bool| {
        let mut of = devices.iter().enumerate();
        of.find(|(_, o)| o.target.is_some() && same(o))
            .map(|(i, _)| i)
    };
    let named = |o: &Device| o.host == d.host && o.account == d.account;
    find(&|o| o.id == d.id)
        .or_else(|| find(&|o| named(o) && o.target == d.target))
        .or_else(|| find(&named))
}
/// A device added at another address than the record it would replace has to be that device:
/// the target of the record, if the host keys kept for the two addresses say so.
fn same_as(d: &Device) -> Result<Option<String>> {
    let devices = store::devices()?;
    let old = record_of(&devices, d).and_then(|i| devices[i].target.clone());
    let new = d.target.as_deref().context("an SSH target is needed")?;
    Ok(match old.filter(|old| old != new) {
        Some(old) if host_keys::same_device(new, &old)? => Some(old),
        _ => None,
    })
}
/// What `record_enrolled` did.
#[derive(Debug, Default)]
struct Recorded {
    /// Its own, or with a number when another device on the list has that one.
    name: String,
    /// Another device on the list with its host name and account, or with its name.
    twin: Option<Device>,
    one_way: bool,
    /// The record it replaced, when that one was core.
    was_core: Option<Device>,
    /// The address of the record it replaced, when that was another one.
    moved_from: Option<String>,
}
impl Recorded {
    /// What the user has to know of the other entries: only they can tell whether the machine
    /// that answered is the one they meant.
    fn notes(&self, d: &Device) -> Vec<String> {
        let (name, target) = (&self.name, d.target.as_deref().unwrap_or_default());
        let mut notes = Vec::new();
        if let Some(old) = &self.moved_from {
            notes.push(format!(
                "this entry was moved: it was at {old} on your list, and is at {target} now. If the machine at {target} is not {name}, that machine passes your login on to {name}. Then put the entry back: cx device edit {name} {old}"
            ));
        }
        if let Some(twin) = &self.twin {
            let other = files::display(&twin.name);
            let alike = twin.host == d.host && twin.account == d.account;
            notes.push(match &twin.target {
                Some(at) if alike => format!(
                    "it is on your list as {name}. {other} ({at}) has the same host name and account, and stays as it is: the SSH host keys do not show that they are one device. If they are, set up anew or moved, remove the old entry: cx device remove {other}"
                ),
                Some(at) => format!("it is on your list as {name}, because {other} ({at}) has that name already"),
                None => format!("it is on your list as {name}, because this device has that name"),
            });
        }
        notes
    }
}
/// Whether a command that names `n` may mean this device.
fn goes_by(o: &Device, n: &str) -> bool {
    o.name.eq_ignore_ascii_case(n) || o.target.as_deref() == Some(n)
}
/// The name for a device: its own, unless another one on the list has it. Then the one with a
/// number it got before, or the first free one.
fn free_name(devices: &[Device], at: Option<usize>, name: &str) -> Result<String> {
    let taken = |n: &str| {
        let mut others = devices.iter().enumerate().filter(|(i, _)| Some(*i) != at);
        others.any(|(_, o)| goes_by(o, n))
    };
    let numbered = |n: &&str| {
        let number = n.strip_prefix(name).and_then(|n| n.strip_prefix('-'));
        number.is_some_and(|n| n.parse::<u16>().is_ok())
    };
    let had = at.map(|i| devices[i].name.as_str()).filter(numbered);
    let own = had.into_iter().chain([name]).map(str::to_owned);
    own.chain((2..200).map(|n| format!("{name}-{n}")))
        .find(|n| !taken(n))
        .context("no free name for it on your list")
}
/// Save an enrolled device with its posture: one-way when asked, or when it already was
/// (also under an id from before a reinstall), else core. A one-way posture is written before
/// the device is listed, and both under the inventory lock, so no other cx process, such as
/// a core sync, ever sees a new device as core.
///
/// Its id, host name and account are only what the device says. So a record changes hands only
/// at the address it had, where the login just checked the host key, or from the address
/// `same` (`same_as`). A core device is made one-way only at the address it had: a robot can
/// pass every login on to one, and the user means the robot.
fn record_enrolled(d: &Device, one_way: bool, same: Option<&str>) -> Result<Recorded> {
    let _guard = store::device_guard()?;
    let mut ds = store::devices()?;
    let target = d.target.as_deref().context("an SSH target is needed")?;
    let shown = |o: &Device| files::display(&o.name);
    let at = match record_of(&ds, d) {
        Some(i) if ds[i].target == d.target || ds[i].target.as_deref() == same => Some(i),
        Some(i) if ds[i].id == d.id => bail!(
            "{target} says it is {}, which you have at {}, but the SSH host keys kept for the two addresses do not show that. Nothing is changed. If it is {0}, remove the old one first (cx device remove {0}) and add it again; if it is another device, a copy of the same disk say, give it its own /etc/machine-id",
            shown(&ds[i]),
            ds[i].target.as_deref().unwrap_or_default(),
        ),
        // Another device with the same host name and account, as robots of one kind have.
        _ => None,
    };
    let mut others = ds.iter().enumerate().filter(|(i, _)| Some(*i) != at);
    if let Some((_, other)) = others.find(|(_, o)| o.target == d.target) {
        bail!(
            "{target} is {}'s address on your list, and the device there now is another one. Nothing is changed. cx tells your devices apart by their addresses, so give this one a name or address of its own, such as its mesh address. If {0} is gone or was set up anew, remove it first: cx device remove {0}",
            shown(other),
        );
    }
    let before = match at {
        Some(i) => Some((ds[i].clone(), store::policy(&ds[i])?.access)),
        None => None,
    };
    let old = before.as_ref().and_then(|(o, _)| o.target.clone());
    let moved_from = old.filter(|old| old != target);
    if let (true, Some(old), Some((core, store::AccessMode::Core))) =
        (one_way, &moved_from, &before)
    {
        bail!(
            "{target} leads to {}, a core device you have at {old}, so it is not made one-way. Nothing is changed. If you meant another device, what answers at {target} passes you on to {0}. If {0} is there now and is to be one-way, add it there without --one-way first, then with it",
            shown(core),
        );
    }
    // A device that is new here, or gets another name than it had, may be taken for another.
    let name = free_name(&ds, at, &d.name)?;
    let had = at.map(|i| ds[i].name.as_str());
    let other = |same: &dyn Fn(&Device) -> bool| {
        let mut others = ds.iter().enumerate().filter(|(i, _)| Some(*i) != at);
        others.find(|(_, o)| same(o)).map(|(_, o)| o.clone())
    };
    let twin = other(&|o| o.target.is_some() && o.host == d.host && o.account == d.account)
        .or_else(|| other(&|o| goes_by(o, &d.name)))
        .filter(|_| had != Some(&name));
    let one_way = one_way
        || before
            .as_ref()
            .is_some_and(|(_, access)| *access == store::AccessMode::Directed);
    if one_way {
        store::set_access(d, store::AccessMode::Directed)?;
    }
    let saved = Device {
        name: name.clone(),
        ..d.clone()
    };
    match at {
        Some(i) => ds[i] = saved,
        None => ds.push(saved),
    }
    store::allow_explicit_enrollment(&d.id)?;
    store::save_devices(&ds)?;
    if !one_way {
        // Core enrollment automatically reconciles verified SSH access. Users can demote
        // them later with `cx device demote` or the device-panel toggle.
        store::set_access(d, store::AccessMode::Core)?;
    }
    let core = before.filter(|(_, access)| *access == store::AccessMode::Core);
    Ok(Recorded {
        name,
        twin,
        one_way,
        was_core: core.map(|(device, _)| device),
        moved_from,
    })
}
fn run() -> Result<()> {
    match Cli::parse().command {
        None => ui::run(),
        Some(Cmd::NativeCommand { payload }) => {
            use base64::Engine;
            anyhow::ensure!(payload.len() <= 32768, "Command payload too large");
            let bytes = base64::engine::general_purpose::STANDARD.decode(payload)?;
            let command: RunCommand = serde_json::from_slice(&bytes)?;
            sessions::execute_command(&command)
        }
        Some(Cmd::Helper) => helper(),
        Some(Cmd::ContainerHelper) => {
            containers::container_home()?;
            helper()
        }
        Some(Cmd::ContainerShell { payload }) => containers::local_shell_payload(&payload),
        Some(Cmd::ContainerProcessStop { id }) => {
            println!("{}", containers::local_stop(&id)?);
            Ok(())
        }
        Some(Cmd::ContainerWheelOwner { id }) => {
            println!("{}", containers::local_wheel_owner(&id)?);
            Ok(())
        }
        Some(Cmd::TrustAnswer { payload }) => trust_answer::run(&payload),
        Some(Cmd::ContainerRun { payload }) => containers::run_payload(&payload),
        Some(Cmd::Containers { device: d }) => {
            println!(
                "{}",
                transport::request(&device(d)?, Operation::Containers)?
            );
            Ok(())
        }
        Some(Cmd::DevcontainerUp {
            workspace,
            device: d,
            yes,
        }) => {
            anyhow::ensure!(yes, "Workspace startup can run configuration hooks and Compose services. Review its config and pass --yes to continue");
            println!(
                "{}",
                transport::request(&device(d)?, Operation::DevcontainerUp { workspace })?
            );
            Ok(())
        }
        Some(Cmd::DevcontainerRebuild { id, device: d, yes }) => {
            anyhow::ensure!(yes, "Rebuild replaces the container and its writable layer, ends its sessions, and runs workspace hooks. Back up container-only files, then pass --yes to proceed");
            let d = device(d)?;
            let c: containers::Container = serde_json::from_value(transport::request(
                &d,
                Operation::ContainerInspect { id },
            )?)?;
            println!(
                "{}",
                transport::request(&d, Operation::DevcontainerRebuild { scope: c.scope() })?
            );
            Ok(())
        }
        Some(Cmd::ContainerStart { id, device: d }) => container_lifecycle_cli(id, d, "start"),
        Some(Cmd::ContainerStop { id, device: d }) => container_lifecycle_cli(id, d, "stop"),
        Some(Cmd::ContainerAccess {
            id,
            device: d,
            disable,
        }) => {
            println!(
                "{}",
                transport::request(
                    &device(d.clone())?,
                    Operation::ContainerAccess {
                        engine: serde_json::from_value::<containers::Container>(
                            transport::request(
                                &device(d.clone())?,
                                Operation::ContainerInspect { id: id.clone() }
                            )?
                        )?
                        .engine,
                        id,
                        enabled: !disable
                    }
                )?
            );
            Ok(())
        }
        Some(Cmd::ContainerFiles {
            id,
            device: d,
            path,
            preview,
        }) => {
            let d = device(d)?;
            let c: containers::Container = serde_json::from_value(transport::request(
                &d,
                Operation::ContainerInspect { id },
            )?)?;
            let op = if preview {
                Operation::Preview { path }
            } else {
                Operation::List { path }
            };
            println!(
                "{}",
                transport::request(
                    &d,
                    Operation::ContainerFiles {
                        scope: c.scope(),
                        operation: Box::new(op)
                    }
                )?
            );
            Ok(())
        }
        Some(Cmd::ContainerProviders {
            id,
            device: selected,
            directory,
        }) => {
            let d = device(selected)?;
            let c: containers::Container = serde_json::from_value(transport::request(
                &d,
                Operation::ContainerInspect { id },
            )?)?;
            let mut scope = c.scope();
            if let Some(folder) = directory {
                scope.folder = folder;
            }
            println!(
                "{}",
                transport::request(&d, Operation::ContainerProviders { scope })?
            );
            Ok(())
        }
        Some(Cmd::ContainerNew {
            id,
            resume,
            device: d,
            provider,
            yolo,
            directory,
        }) => {
            anyhow::ensure!(
                !resume || model::agent(&provider).is_some_and(|a| a.container),
                "resume is available only for container agents"
            );
            let d = device(d)?;
            let c: containers::Container = serde_json::from_value(transport::request(
                &d,
                Operation::ContainerInspect { id },
            )?)?;
            let mut scope = c.scope();
            if let Some(folder) = directory {
                scope.folder = folder;
            }
            let request = CreateSession {
                key: format!("container-{}-{}", std::process::id(), transport::now()),
                directory: scope.folder.clone(),
                provider,
                name: String::new(),
                resume,
                resume_pick: resume,
                claude_account: None,
                model: None,
                effort: None,
                resume_id: None,
            };
            println!(
                "{}",
                transport::request(
                    &d,
                    if request.provider == "shell" {
                        Operation::ContainerCreate {
                            scope,
                            request,
                            yolo,
                        }
                    } else {
                        Operation::ContainerAgentCreate {
                            scope,
                            request,
                            yolo,
                        }
                    }
                )?
            );
            Ok(())
        }
        Some(Cmd::Restart { state }) => ui::run_restored(Some(&state)),
        Some(Cmd::Update {
            device: selected,
            check,
            automatic,
            json,
        }) => {
            if let Some(selected) = selected {
                let host = device(Some(selected))?;
                let outcome = transport::update_device(&host)?;
                if json {
                    println!("{}", outcome);
                } else {
                    println!(
                        "{} · {} · cx {}",
                        host.name,
                        outcome["state"].as_str().unwrap_or("unavailable"),
                        outcome["version"].as_str().unwrap_or("unknown")
                    );
                }
                return Ok(());
            }
            let mut version = env!("CARGO_PKG_VERSION").to_string();
            let (state, message, launch) = match update::check(!automatic)? {
                update::CheckOutcome::Ready(plan) if !check => {
                    let path = update::install(&plan)?;
                    version = plan.version.clone();
                    ("updated", format!("Updated cx to {}", version), Some(path))
                }
                update::CheckOutcome::Ready(plan) => {
                    version = plan.version;
                    ("ready", format!("Verified cx {} ready", version), None)
                }
                update::CheckOutcome::Current => {
                    // Keep the interactive command consistent with the update path:
                    // after reporting the result, return to the normal workspace.
                    (
                        "current",
                        format!("cx {} is current", version),
                        Some(self_exe()?),
                    )
                }
                update::CheckOutcome::Offline => (
                    "offline",
                    format!("Update service unreachable · keeping cx {}", version),
                    None,
                ),
                update::CheckOutcome::Unavailable(message) => (
                    "unavailable",
                    format!("{} · keeping current cx", message),
                    None,
                ),
                update::CheckOutcome::Skipped => (
                    "busy",
                    "Update check deferred · keeping current cx".into(),
                    None,
                ),
            };
            if json {
                println!("{}", serde_json::json!({"state":state,"version":version}));
            } else {
                println!("{message}");
            }
            if !json && !automatic && unsafe { libc::isatty(libc::STDIN_FILENO) } != 0 {
                if let Some(path) = launch {
                    if state == "current" {
                        std::env::set_var(
                            "CX_STARTUP_NOTICE",
                            format!("cx {} is already up to date", version),
                        );
                    }
                    use std::os::unix::process::CommandExt;
                    return Err(Command::new(path).exec().into());
                }
            }
            Ok(())
        }
        Some(Cmd::Orphans { clean, json }) => orphans::run(clean, json),
        Some(Cmd::Reset) => {
            println!("{}", serde_json::to_string_pretty(&sessions::reset()?)?);
            Ok(())
        }
        Some(Cmd::Copy {
            source,
            destination,
            source_device,
            destination_device,
            source_container,
            destination_container,
            cut,
            conflict,
            key,
        }) => {
            let source_device = device(source_device)?;
            let destination_device = device(destination_device)?;
            let resolve_scope = |device: &model::Device,
                                 id: Option<String>|
             -> Result<Option<model::ContainerScope>> {
                id.map(|id| {
                    let c: containers::Container = serde_json::from_value(transport::request(
                        device,
                        Operation::ContainerInspect { id },
                    )?)?;
                    Ok(c.scope())
                })
                .transpose()
            };
            let spec = TransferSpec {
                source_container: resolve_scope(&source_device, source_container)?,
                destination_container: resolve_scope(&destination_device, destination_container)?,
                source: source_device,
                source_path: source,
                destination: destination_device,
                destination_path: destination,
                cut,
                source_identity: None,
                conflict,
                key: key
                    .unwrap_or_else(|| format!("copy-{}-{}", std::process::id(), transport::now())),
            };
            println!("{}", transfers::start(&spec)?);
            Ok(())
        }
        Some(Cmd::Jobs) => {
            println!("{}", transfers::jobs()?);
            Ok(())
        }
        Some(Cmd::Cancel { key }) => {
            println!("{}", transfers::cancel(&key)?);
            Ok(())
        }
        Some(Cmd::TransferWorker { spec }) => {
            use std::io::Read;
            use std::os::unix::fs::OpenOptionsExt;
            let f = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(spec)?;
            let s: TransferSpec = serde_json::from_reader(f.take(1024 * 1024))?;
            transfers::worker(&s)
        }
        Some(Cmd::SessionSaver) => restore::saver(),
        Some(Cmd::Restore {
            ids,
            all,
            dismiss,
            undo,
            device: d,
            save,
            prepare,
            timeout,
            cancel,
            json,
        }) => match (prepare, cancel) {
            (true, _) => restore::prepare(timeout),
            (_, true) => restore::cancel(),
            _ => restore::cli(ids, all, dismiss, d, save, undo, json),
        },
        Some(Cmd::NativeWheel {
            pane,
            direction,
            x,
            y,
            client,
        }) => sessions::native_wheel(&pane, &direction, x, y, client),
        Some(Cmd::NativeAttachChecked { payload }) => sessions::native_attach_checked(&payload),
        Some(Cmd::NativeAttachCheck {
            payload,
            server_pid,
            session_id,
            created,
        }) => sessions::native_attach_check(&payload, server_pid, &session_id, &created),
        Some(Cmd::NativeAttach { external, args }) => {
            if args.first().map(String::as_str) != Some("attach-session") {
                bail!("invalid native operation")
            };
            let p = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".local/bin/tmux");
            let mut c = Command::new(if p.is_file() {
                p
            } else {
                std::path::PathBuf::from("tmux")
            });
            c.arg("-u");
            if let Some(terminal) = sessions::attach_terminal()? {
                c.env("TERM", terminal);
            }
            if external {
                c.env_remove("TMUX").env_remove("TMUX_PANE");
            }
            if !external {
                sessions::configure_managed()?;
                let target = args
                    .windows(2)
                    .find(|pair| pair[0] == "-t")
                    .map(|pair| pair[1].as_str())
                    .context("native attachment requires a session target")?;
                sessions::refresh_managed_status(target)?;
                // A focus attach cancels a leftover scrollback (copy-mode) view so
                // it lands live; a read-only watch (`-r`) keeps it. See exit_copy_mode.
                if !args.iter().any(|a| a == "-r") {
                    sessions::exit_copy_mode(target);
                }
                c.arg("-S").arg(sessions::socket()?);
            }
            let status = c.args(args).status()?;
            if !status.success() {
                bail!("native tmux failed")
            };
            Ok(())
        }
        Some(Cmd::Add {
            target,
            via,
            minimal,
            one_way,
        }) => {
            let gateway = via.map(|name| device(Some(name))).transpose()?;
            add_via_mode(&target, gateway.as_ref(), minimal, one_way).map(|_| ())
        }
        Some(Cmd::LaunchShell { shell, device: d }) => {
            println!(
                "{}",
                transport::request(&device(d)?, Operation::SetLaunchShell { shell })?
            );
            Ok(())
        }
        Some(Cmd::SharePlan { id, observation }) => {
            use std::io::Read;
            let mut bytes = Vec::new();
            std::fs::File::open(observation)?
                .take(256 * 1024 + 1)
                .read_to_end(&mut bytes)?;
            anyhow::ensure!(
                bytes.len() <= 256 * 1024,
                "sharing observation exceeds limit"
            );
            let observation: sharing_lan::Observation = serde_json::from_slice(&bytes)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&sharing_lan::preview(
                    &id,
                    observation,
                    transport::now()
                )?)?
            );
            Ok(())
        }
        Some(Cmd::Access {
            from,
            to,
            graph,
            install_route,
        }) => {
            use std::io::Read;
            let mut bytes = Vec::new();
            std::fs::File::open(graph)?
                .take(256 * 1024 + 1)
                .read_to_end(&mut bytes)?;
            anyhow::ensure!(bytes.len() <= 256 * 1024, "access policy exceeds limit");
            let graph: access::Graph = serde_json::from_slice(&bytes)?;
            let connection = graph.connection(&from, &to, transport::now())?;
            if install_route {
                let _maintenance = update::maintenance_lock()?;
                anyhow::ensure!(
                    store::devices()?
                        .iter()
                        .any(|d| d.target.as_deref() == Some(&connection.target)),
                    "enroll and verify destination identity before installing its route"
                );
                edges::check_route(&connection.target, &connection.jumps)?;
                store::set_route(&connection.target, &connection.jumps)?;
            }
            println!("{}", serde_json::to_string_pretty(&connection)?);
            Ok(())
        }
        Some(Cmd::Terminal { device: d }) => sessions::login_terminal(&device(d)?),
        Some(Cmd::Mesh { args }) => mesh::run(&args),
        Some(Cmd::Invite { args }) => mesh::run(
            &[
                vec!["invite".into(), "--backend".into(), "ssh-overlay".into()],
                args,
            ]
            .concat(),
        ),
        Some(Cmd::Join { args }) => mesh::run(&[vec!["pair".into()], args].concat()),
        Some(Cmd::Claude { args }) => cli::claude(args),
        Some(Cmd::Codex(a)) => cli::launch(model::CODEX.id, a),
        Some(Cmd::Agy(a)) => cli::launch(model::AGY.id, a),
        Some(Cmd::Opencode(a)) => cli::launch(model::OPENCODE.id, a),
        Some(Cmd::Shell {
            dir,
            device,
            no_ui,
            detach,
            prompt,
            name,
            replace,
        }) => cli::launch(
            "shell",
            cli::LaunchArgs {
                dir,
                device,
                no_ui,
                detach,
                name,
                prompt,
                replace,
                ..Default::default()
            },
        ),
        Some(Cmd::Send {
            id,
            text,
            file,
            keys,
            no_enter,
            dry_run,
            force,
            device,
        }) => agent_control::send(&id, text, file, keys, no_enter, device, dry_run, force),
        Some(Cmd::Resume { id, text, check }) => agent_control::resume(&id, Some(text), check),
        Some(Cmd::Question { id }) => questions::question(&id),
        Some(Cmd::Answer {
            id,
            tool_use,
            option,
            other,
            question,
        }) => questions::answer(
            &id,
            questions::Request::parse(tool_use, &option, other, question),
        ),
        Some(Cmd::Read {
            id,
            lines,
            screen,
            scrollback,
            since,
            json,
            device,
        }) => agent_control::read(&id, lines, scrollback, screen, json, since, device),
        Some(Cmd::Wait {
            ids,
            all,
            quiet,
            timeout,
            text,
            device,
        }) => agent_control::wait(ids, all, quiet, timeout, text, device),
        Some(Cmd::Clear {
            own: true,
            cancel: true,
            ..
        }) => self_clear::cancel(),
        Some(Cmd::Clear {
            id,
            own,
            status: true,
            ..
        }) => self_clear::status(if own { None } else { id.as_deref() }),
        Some(Cmd::Clear {
            id,
            own,
            handoff,
            prompt,
            discard,
            dry_run,
            device,
            ..
        }) => agent_control::clear(id, own, handoff, prompt, discard, device, dry_run),
        Some(Cmd::ClearWait { id, token }) => self_clear::wait(&id, &token),
        Some(Cmd::Compact {
            id,
            focus,
            timeout,
            dry_run,
            device,
        }) => agent_control::compact(&id, focus, timeout, device, dry_run),
        Some(Cmd::Handoff {
            id,
            out,
            timeout,
            dry_run,
            device,
        }) => agent_control::handoff(&id, out, timeout, device, dry_run),
        Some(Cmd::Move {
            id,
            to,
            dir,
            sync,
            timeout,
            device,
        }) => agent_control::move_session(&id, to, dir, sync, device, timeout),
        Some(Cmd::Sync {
            src,
            dst,
            delete,
            exclude,
            dry_run,
        }) => sync::run(
            &src,
            &dst,
            sync::Options {
                delete,
                exclude,
                dry_run,
            },
        ),
        Some(Cmd::Skill {
            command: SkillCmd::Install { force },
        }) => agent_control::install_skill(force),
        Some(Cmd::Skill {
            command: SkillCmd::Show,
        }) => {
            print!("{}", agent_control::SKILL);
            Ok(())
        }
        Some(Cmd::Exit { now, force }) => agent_control::exit_own(now, force),
        Some(Cmd::Kill {
            session,
            device,
            yes,
        }) => cli::kill(&session, device, yes),
        Some(Cmd::Adopt {
            terminal,
            device,
            no_ui,
        }) => cli::adopt(terminal, device, no_ui),
        Some(Cmd::Secrets { command }) => secrets::run_cli(command),
        Some(Cmd::Edge { command }) => edge_cli(command),
        Some(Cmd::Device { command }) => {
            match command {
                DeviceCommand::Edit { name, target } => {
                    let device = enrolled_device(&name)?;
                    let updated = store::update_target(&device, &target)?;
                    println!("{}", serde_json::to_string_pretty(&updated)?);
                }
                DeviceCommand::Sync => {
                    println!("{}", serde_json::to_string_pretty(&peers::sync()?)?);
                }
                DeviceCommand::Pair {
                    name,
                    return_target,
                } => {
                    let device = enrolled_device(&name)?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&peers::pair(&device, &return_target)?)?
                    );
                }
                DeviceCommand::Ptrace {
                    name,
                    action,
                    binary,
                } => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&device_ptrace(&name, action, binary)?)?
                    );
                }
                DeviceCommand::Promote { name } => {
                    let device = enrolled_device(&name)?;
                    let policy = store::set_access(&device, store::AccessMode::Core)?;
                    let setup = peers::sync()?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "device": device.name,
                            "access": policy.access,
                            "availability": policy.availability,
                            "bidirectional": setup["state"] == "ready",
                            "setup": setup,
                        }))?
                    );
                }
                DeviceCommand::Remove { name } => {
                    // Also unpins it and drops its cx-managed-peer authorization (MB-9/MB-12).
                    let (removed, ssh) = peer_ssh::remove_device(&name)?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "removed": removed.name,
                            "id": removed.id,
                            "ssh": ssh,
                        }))?
                    );
                }
                DeviceCommand::Demote { name } => {
                    let device = enrolled_device(&name)?;
                    let policy = store::set_access(&device, store::AccessMode::Directed)?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "device": device.name,
                            "access": policy.access,
                            "availability": policy.availability,
                            "bidirectional": false,
                        }))?
                    );
                }
                DeviceCommand::Availability { name, state } => {
                    let device = enrolled_device(&name)?;
                    let availability = match state {
                        AvailabilityState::Up => store::Availability::UsuallyUp,
                        AvailabilityState::Down => store::Availability::UsuallyDown,
                    };
                    let policy = store::set_availability(&device, availability)?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "device": device.name,
                            "access": policy.access,
                            "availability": policy.availability,
                            "automatic_refresh": policy.availability == store::Availability::UsuallyUp,
                        }))?
                    );
                }
                DeviceCommand::Policy { name } => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&device_policy_report(&name)?)?
                    );
                }
            }
            Ok(())
        }
        Some(Cmd::Devices) => {
            println!("{}", serde_json::to_string_pretty(&store::devices()?)?);
            Ok(())
        }
        Some(Cmd::RouteSearch { device: d, failed }) => {
            transport::route_search(&device(Some(d))?, failed)
        }
        Some(Cmd::Prewarm { device: d }) => {
            let replaced = transport::prewarm_blocking(&device(Some(d))?)?;
            println!(
                "{}",
                if replaced {
                    "ready (replaced an unresponsive connection)"
                } else {
                    "ready"
                }
            );
            Ok(())
        }
        Some(Cmd::History(a)) => history::cli(a),
        Some(Cmd::Sessions { device: d, json: _ }) => {
            let d = device(d)?;
            let listing = transport::request(&d, Operation::Sessions)?;
            println!("{}", agent_control::with_launchers(&d, listing));
            Ok(())
        }
        Some(Cmd::New {
            device: d,
            provider,
            directory,
            key,
            name,
            yolo,
        }) => {
            let key = key.unwrap_or_else(|| format!("{}-{}", std::process::id(), transport::now()));
            let name = name.unwrap_or_default();
            anyhow::ensure!(
                !yolo || provider != "shell",
                "YOLO applies only to Codex or Claude sessions"
            );
            let spec = CreateSession {
                key,
                directory,
                provider,
                name,
                resume: false,
                resume_pick: false,
                claude_account: None,
                model: None,
                effort: None,
                resume_id: None,
            };
            let op = if yolo {
                Operation::CreateYolo(spec)
            } else {
                Operation::Create(spec)
            };
            println!("{}", transport::request(&device(d)?, op)?);
            Ok(())
        }
        Some(Cmd::Attach {
            id,
            device: d,
            observe,
            no_ui,
        }) => {
            let d = device(d)?;
            let list: Vec<Session> =
                serde_json::from_value(transport::request(&d, Operation::Sessions)?)?;
            let s = cli::pick_attach(&list, &id)?;
            if observe {
                cli::observe(&d, s)
            } else {
                cli::attach(&d, s, !no_ui)
            }
        }
        Some(Cmd::Files { path, device: d }) => {
            println!(
                "{}",
                transport::request(&device(d)?, Operation::List { path })?
            );
            Ok(())
        }
        Some(Cmd::Network { device: d }) => {
            println!("{}", transport::request(&device(d)?, Operation::Network)?);
            Ok(())
        }
    }
}
/// This cx's executable, for handing to another process or re-executing it. After an
/// update renamed a new binary over this one, /proc/self/exe reads "<path> (deleted)":
/// the new binary at that install path is used then (a regular executable owned by this
/// user or root), else the original path.
fn self_exe() -> Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(replaced_exe(&exe).unwrap_or(exe))
}
fn replaced_exe(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    if exe.exists() {
        return None;
    }
    let path = exe.as_os_str().as_bytes().strip_suffix(b" (deleted)")?;
    let path = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(path));
    let m = std::fs::metadata(&path).ok()?;
    let owner = m.uid() == unsafe { libc::geteuid() } || m.uid() == 0;
    (m.is_file() && m.mode() & 0o111 != 0 && owner).then_some(path)
}
#[derive(Subcommand)]
enum SkillCmd {
    /// Write it to ~/.claude/skills/cx-orchestrate/SKILL.md (--force replaces an edited copy).
    Install {
        #[arg(long)]
        force: bool,
    },
    /// Print it.
    Show,
}

fn main() {
    if auth::is_askpass_client() {
        std::process::exit(if auth::askpass_client().is_ok() { 0 } else { 1 });
    }
    if let Err(e) = run() {
        if !e.is::<cli::DetachFailed>() {
            eprintln!("cx: {e:#}");
        }
        std::process::exit(1)
    }
}

#[cfg(test)]
mod self_exe_tests {
    use super::replaced_exe;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn a_replaced_binary_resolves_to_the_new_file_at_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let cx = dir.path().join("cx");
        let deleted = dir.path().join("cx (deleted)");
        // Nothing at the install path: keep the original.
        assert_eq!(replaced_exe(&deleted), None);
        std::fs::write(&cx, b"new").unwrap();
        std::fs::set_permissions(&cx, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(replaced_exe(&deleted), None, "not executable");
        std::fs::set_permissions(&cx, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(replaced_exe(&deleted), Some(cx.clone()));
        // A path that exists or carries no suffix is used as it is.
        assert_eq!(replaced_exe(&cx), None);
        std::fs::write(&deleted, b"literal").unwrap();
        assert_eq!(replaced_exe(&deleted), None);
        // A directory is not a binary.
        let dir_deleted = dir.path().join("sub (deleted)");
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        assert_eq!(replaced_exe(&dir_deleted), None);
    }
}

#[cfg(test)]
mod enrollment_tests {
    use super::*;
    #[test]
    fn join_passes_its_arguments_to_mesh_pair() {
        let cli =
            Cli::try_parse_from(["cx", "join", "7K2Q-M9XD-4HT", "10.0.0.2", "--json"]).unwrap();
        let Some(Cmd::Join { args }) = cli.command else {
            panic!("not join");
        };
        assert_eq!(args, ["7K2Q-M9XD-4HT", "10.0.0.2", "--json"]);
        let cli = Cli::try_parse_from(["cx", "invite", "--hours", "0.5", "--json"]).unwrap();
        let Some(Cmd::Invite { args }) = cli.command else {
            panic!("not invite");
        };
        assert_eq!(args, ["--hours", "0.5", "--json"]);
    }
    #[test]
    fn exited_installer_cannot_leave_writer_or_reader_blocked() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 30 & exit 0"])
            .stdin(Stdio::piped());
        let started = std::time::Instant::now();
        // Exceeds a pipe buffer; an inherited descendant never consumes it.
        let result = enrollment_command(command, Some(vec![0u8; 1024 * 1024]));
        assert!(result.is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
    }
    #[test]
    fn a_refusal_wins_over_the_broken_pipe_it_causes() {
        let failure = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]).stdin(Stdio::piped());
            let out = enrollment_command(command, Some(vec![0u8; 1024 * 1024])).unwrap();
            assert!(!out.status.success());
            enrollment_failure(&out)
        };
        assert_eq!(
            failure("echo 'TOKEN=secret' >&2; printf 'cx: note: fixed\\ncx: \\033[1m/a is\\tbad\\n' >&2; exit 1"),
            "[1m/a is bad"
        );
        let silent = failure("echo TOKEN=secret >&2; exit 3");
        assert!(
            silent.contains("status 3") && !silent.contains("TOKEN"),
            "{silent}"
        );
        assert_eq!(
            failure("echo 'Connection refused' >&2; exit 255"),
            "Connection refused"
        );
        // More than a pipe and more than is kept: drained, and still bounded.
        let long = failure("printf 'cx: ' >&2; head -c 300000 /dev/zero | tr '\\0' x >&2; exit 1");
        assert_eq!(long.chars().count(), 400);
    }
    #[test]
    fn a_process_left_holding_stderr_does_not_hold_up_enrollment() {
        let mut command = Command::new("sh");
        command.args([
            "-c",
            "setsid sleep 20 >/dev/null </dev/null & echo 'cx: why' >&2; exit 1",
        ]);
        let started = std::time::Instant::now();
        let out = enrollment_command(command, None).unwrap();
        assert_eq!(enrollment_failure(&out), "why");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }
    #[test]
    fn both_enrollment_scripts_check_directories_alike() {
        let check = |script: &'static str| {
            let (_, rest) = script.split_once("# -- directory check").unwrap();
            rest.split_once("# -- end of the directory check --")
                .unwrap()
                .0
        };
        assert_eq!(
            check(include_str!("../scripts/enroll-helper.sh")),
            check(include_str!("../scripts/enroll-tmux.sh"))
        );
    }
    #[test]
    fn a_one_way_device_stays_so_when_added_again_or_reinstalled() {
        store::isolate_test_state();
        let device = |id: &str, host: &str, account: &str| Device {
            id: format!("{id}:{account}"),
            name: host.into(),
            target: Some(format!("{account}@{host}.example")),
            account: account.into(),
            host: host.into(),
            status: "reachable".into(),
            observed_at: 0,
        };
        let access = |d: &Device| store::policy(d).unwrap().access;
        let robot = device("m1", "robot", "r");
        let first = record_enrolled(&robot, true, None).unwrap();
        assert!(first.one_way && first.was_core.is_none());
        assert!(record_enrolled(&robot, false, None).unwrap().one_way);
        // A new machine id after a reinstall: the same host and account.
        let reinstalled = device("m2", "robot", "r");
        assert!(record_enrolled(&reinstalled, false, None).unwrap().one_way);
        assert_eq!(access(&reinstalled), store::AccessMode::Directed);
        assert_eq!(
            store::devices().unwrap().len(),
            2,
            "this device and the robot"
        );
        // Core stays the default; its record is handed back when it becomes one-way.
        let laptop = device("m3", "laptop", "u");
        assert!(!record_enrolled(&laptop, false, None).unwrap().one_way);
        assert_eq!(access(&laptop), store::AccessMode::Core);
        let now = record_enrolled(&laptop, true, None).unwrap();
        assert!(now.one_way && now.was_core.unwrap().id == laptop.id);
        assert_eq!(access(&laptop), store::AccessMode::Directed);
        // A device with this one's host name and account is another device, not a replacement.
        let local = store::local_device();
        let twin = device("m4", &local.host, &local.account);
        record_enrolled(&twin, false, None).unwrap();
        assert!(store::devices().unwrap().iter().any(|d| d.target.is_none()));
    }
    #[test]
    fn a_record_changes_hands_only_for_the_key_kept_for_it() {
        store::isolate_test_state();
        let device = |id: &str, host: &str, target: &str| Device {
            id: format!("{id}:u"),
            name: host.into(),
            target: Some(target.into()),
            account: "u".into(),
            host: host.into(),
            status: "reachable".into(),
            observed_at: 0,
        };
        let listed = || {
            let mut all = store::devices().unwrap();
            all.retain(|d| d.target.is_some());
            all.sort_by(|a, b| a.target.cmp(&b.target));
            all.iter()
                .map(|d| (d.id.clone(), d.target.clone().unwrap()))
                .collect::<Vec<_>>()
        };
        let laptop = device("m1", "laptop", "u@laptop.example");
        record_enrolled(&laptop, false, None).unwrap();
        let before = listed();
        // Another machine that says it is the laptop, by its id: nothing changes for the laptop.
        let claims = device("m1", "laptop", "u@robot.example");
        for same in [None, Some("u@other.example")] {
            for one_way in [true, false] {
                let error = record_enrolled(&claims, one_way, same).unwrap_err();
                assert!(error.to_string().contains("host key"), "{error:#}");
                assert_eq!(listed(), before);
                assert_eq!(
                    store::policy(&laptop).unwrap().access,
                    store::AccessMode::Core
                );
            }
        }
        // By its host name and account only: another device, as two robots of one kind are.
        let twin = device("m2", "laptop", "u@robot.example");
        let added = record_enrolled(&twin, true, None).unwrap();
        assert!(added.was_core.is_none() && added.moved_from.is_none());
        assert_eq!(listed().len(), 2);
        assert_eq!(
            store::policy(&laptop).unwrap().access,
            store::AccessMode::Core
        );
        // Each has a name of its own, and the user hears of the other one and where it is.
        assert_eq!(added.name, "laptop-2");
        let said = added.notes(&twin).join(" ");
        for part in ["laptop-2", "u@laptop.example", "cx device remove laptop"] {
            assert!(said.contains(part), "{said}");
        }
        let again = record_enrolled(&twin, true, None).unwrap();
        assert_eq!(again.name, "laptop-2");
        assert!(again.notes(&twin).is_empty(), "{:?}", again.notes(&twin));
        // At another address with the key kept for the laptop: the laptop, or a robot that passes
        // every login on to it. The user who asks for one-way means a robot.
        let moved = device("m1", "laptop", "u@100.96.0.7");
        let before = listed();
        let error = record_enrolled(&moved, true, Some("u@laptop.example")).unwrap_err();
        assert!(error.to_string().contains("core device"), "{error:#}");
        assert_eq!(listed(), before);
        assert_eq!(
            store::policy(&laptop).unwrap().access,
            store::AccessMode::Core
        );
        let now = record_enrolled(&moved, false, Some("u@laptop.example")).unwrap();
        assert_eq!(now.moved_from.as_deref(), Some("u@laptop.example"));
        assert_eq!(now.name, "laptop");
        let said = now.notes(&moved).join(" ");
        assert!(
            said.ends_with("cx device edit laptop u@laptop.example"),
            "{said}"
        );
        assert!(listed().contains(&("m1:u".into(), "u@100.96.0.7".into())));
        assert_eq!(listed().len(), 2);
    }
    /// 0.8.41 gave a second device with the same host name the same name: a command for that name
    /// acted on the first one, which may be the user's own.
    #[test]
    fn a_name_two_devices_have_is_refused_and_not_given_again() {
        store::isolate_test_state();
        let device = |id: &str, target: &str| Device {
            id: format!("{id}:u"),
            name: "hub".into(),
            target: Some(target.into()),
            account: "u".into(),
            host: "hub".into(),
            status: "reachable".into(),
            observed_at: 0,
        };
        let mut both = store::devices().unwrap();
        both.extend([device("m1", "u@one.example"), device("m2", "u@two.example")]);
        store::save_devices(&both).unwrap();
        for error in [
            enrolled_device("hub").unwrap_err(),
            store::remove_device("hub").unwrap_err(),
            edges::resolve("hub").unwrap_err(),
        ] {
            let error = error.to_string();
            assert!(
                error.contains("u@one.example") && error.contains("u@two.example"),
                "{error}"
            );
        }
        assert_eq!(store::devices().unwrap().len(), 3);
        // Added again, the second one gets a name of its own.
        let again = record_enrolled(&device("m2", "u@two.example"), true, None).unwrap();
        assert_eq!(again.name, "hub-2");
        assert_eq!(enrolled_device("hub").unwrap().id, "m1:u");
        assert_eq!(enrolled_device("m2:u").unwrap().name, "hub-2");
        assert_eq!(store::remove_device("u@two.example").unwrap().id, "m2:u");
        // Another account of the same machine, and an SSH alias that is one's address, too.
        let mut root = device("m1", "root@one.example");
        (root.id, root.account) = ("m1:root".into(), "root".into());
        let added = record_enrolled(&root, true, None).unwrap();
        assert_eq!(added.name, "hub-2");
        assert!(added.notes(&root)[0].contains("u@one.example"));
        let mut alias = device("m3", "Hub");
        (alias.name, alias.host) = ("Hub".into(), "otter".into());
        assert_eq!(record_enrolled(&alias, true, None).unwrap().name, "Hub-3");
    }
    /// Two robots behind different routers can have one address. On one list they would be one
    /// device: the second would get the first one's host key, ways and keys.
    #[test]
    fn a_second_device_at_an_address_on_the_list_is_refused() {
        store::isolate_test_state();
        let device = |id: &str, host: &str, target: &str| Device {
            id: format!("{id}:u"),
            name: host.into(),
            target: Some(target.into()),
            account: "u".into(),
            host: host.into(),
            status: "reachable".into(),
            observed_at: 0,
        };
        let rover = device("m1", "rover", "u@192.168.8.5");
        record_enrolled(&rover, true, None).unwrap();
        for one_way in [true, false] {
            let otter = device("m2", "otter", "u@192.168.8.5");
            let error = record_enrolled(&otter, one_way, None).unwrap_err();
            assert!(error.to_string().contains("rover's address"), "{error:#}");
        }
        // Nor by moving there.
        record_enrolled(&device("m2", "otter", "u@192.168.8.6"), true, None).unwrap();
        let moved = device("m2", "otter", "u@192.168.8.5");
        assert!(record_enrolled(&moved, true, Some("u@192.168.8.6")).is_err());
        let listed = store::devices().unwrap();
        let targets: Vec<_> = listed.iter().filter_map(|d| d.target.as_deref()).collect();
        assert_eq!(targets, ["u@192.168.8.5", "u@192.168.8.6"]);
    }
    #[test]
    fn what_a_device_says_of_itself_is_taken_only_when_plain() {
        let said = |account: &str, host: &str, id: &str| {
            store::plain_identity(&Device {
                id: id.into(),
                name: "robot".into(),
                target: Some("robot@robot.example".into()),
                account: account.into(),
                host: host.into(),
                status: String::new(),
                observed_at: 0,
            })
        };
        for account in ["robot", "first.last", "svc_a-1", "_www", "1user"] {
            said(account, "robot-7.local", &format!("ab12:{account}")).unwrap();
            assert!(store::valid_account(account));
        }
        let long = "a".repeat(300);
        for bad in [
            "",
            "a b",
            "a\nMatch all",
            "a\tb",
            "a\"b",
            "a'b",
            "a\\b",
            "a#b",
            "-oX",
            ".a",
            "a%h",
            "a$b",
            "a*b",
            "a@b",
            "a\u{e9}b",
            "a,b",
            &long,
        ] {
            assert!(said(bad, "robot", "ab12:robot").is_err(), "account {bad:?}");
            assert!(said("robot", bad, "ab12:robot").is_err(), "host {bad:?}");
            assert!(said("robot", "robot", bad).is_err(), "id {bad:?}");
        }
    }
}

fn container_lifecycle_cli(id: String, target: Option<String>, action: &str) -> Result<()> {
    let device = device(target)?;
    let c: containers::Container = serde_json::from_value(transport::request(
        &device,
        Operation::ContainerInspect { id },
    )?)?;
    println!(
        "{}",
        transport::request(
            &device,
            Operation::ContainerLifecycle {
                id: c.id,
                engine: c.engine,
                started_at: c.started_at,
                action: action.into()
            }
        )?
    );
    Ok(())
}
