# Claude: lend your Claude Code gateway with one line

`cx claude lend` hands a teammate your Claude Code gateway (a [better-ccflare](https://github.com/tombii/better-ccflare)
behind Cloudflare Access, optionally also on the mesh) in one step. It needs a `cx mesh` (docs/mesh.md): the
mesh's Worker serves the codes. (`cx claude` with no lending command starts a Claude session instead; see the user guide.) `cx claude route`
sends one model family to one account for a while ([below](#route-one-model-family-to-one-account-for-a-while)).

```sh
# owner
cx claude lend evan --days 30        # a gateway key, an Access service token and its policy, and a code (--hours H)
cx claude list                       # lends: pending, claimed or revoked, key state, expiry
cx claude revoke evan                # policy, service token, the key (disabled), a pending code
cx claude revoke --expired           # every lend past its expiry

# the teammate, no cx needed
curl -sL mesh.example.org/claude/<code>|sh     # Linux, macOS
irm mesh.example.org/claude/<code>|iex         # Windows PowerShell
```

`lend` prints the two one-liners. The script writes `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN` and, off the
mesh, `ANTHROPIC_CUSTOM_HEADERS` (the CF-Access headers) into the `env` of `~/.claude/settings.json`
(`$CLAUDE_CONFIG_DIR` when set). It merges them into what is there, after a timestamped backup, then sends one free
request (token counting) and prints `ready`. Every command takes `--json` and `--config PATH`.

## Config

Add to the mesh config (`~/.config/cx/mesh/config.toml`):

```toml
[claude]
gateway = ["ssh", "gw-host", "docker", "exec", "better-ccflare", "better-ccflare"]  # runs the better-ccflare CLI
base_url = "https://claude.example.org"   # the gateway behind Access; the Access app on this host admits the lends
mesh_url = "http://100.96.0.5:8081"       # optional: the gateway on a mesh address, no Access token needed
# access_app = "<id or domain>"  prefix = "cc-lend-"  days = 30  code_hours = 24
```

The Worker needs no new settings; after updating cx, run `cx mesh deploy` once so it serves `/claude/`.

The Cloudflare API token (`$CLOUDFLARE_API_TOKEN`, the credentials file, or cx's stored `cloudflare.api_token`, see
[secrets.md](secrets.md#meshpy)) is used by claude.py for Access; the `gateway` command runs with
`$CLOUDFLARE_API_TOKEN` removed from its environment, so it never receives the admin token.

## What a lend is

Everything is named `<prefix><name>`, so `revoke` finds it again without local state:

- **A gateway key**, through better-ccflare's own CLI (`--generate-api-key`). The CLI shows a key only when it
  makes one, so a new lend of a name replaces the old one.
- **An Access service token**, which lasts as long as the lend, and **an app policy** (`non_identity`, that token
  only) on the gateway's Access app. `--mesh-only` skips both.
- **A code**: 12 characters, single use, `code_hours` long. The Worker keeps the bundle sealed (AES-GCM, with a key
  derived from the code) and stores only the code's SHA-256. Opening the link (`GET /claude/<code>`) returns the
  script and claims nothing, so a chat preview cannot use it up. The script claims the bundle once over HTTPS
  (`POST /v1/claude/claim`) and the Worker then deletes it. Claims are rate limited per address.

**The route:** when `mesh_url` answers `/health` from the teammate's machine, the script uses it and writes no Access
headers. Otherwise it uses `base_url` with the headers. A `--mesh-only` lend that cannot reach the mesh stops before
it claims, so the code still works once the machine joins. `CLAUDE_LEND_ROUTE=mesh|access` forces a route.

On the mesh, the gateway key is the only check. It stays valid until `revoke`, so run `cx claude revoke --expired`
from time to time. Off the mesh, Access also stops at the token's expiry.

The secrets never appear in logs or argv: the script keeps them in mode-600 temporary files and its curl config.

## Route: one model family to one account, for a while

`cx claude route` sends every request of one model family (`fable`, `opus`, `sonnet` or `haiku`) to one gateway
account until a time, then puts the gateway back by itself. For example, a teammate's account whose limits just
reset absorbs the Fable traffic:

```sh
cx claude route fable --to mate --for 3h          # or --until 18:30 (local), or --until-reset
cx claude route fable --to mate --until-reset --strict
cx claude route                                   # status: the routes, their end, the timer, the saved switches
cx claude route fable --off                       # put it back now
```

`--until-reset` ends the route when the account's 5-hour usage window resets, as the gateway last saw it; when the
gateway has no usage data for the account yet it refuses. A route lasts between a minute and 31 days. The account is
found by its gateway name (`better-ccflare --list`): an exact name or id, else the one case-insensitive match; an
unknown or ambiguous name is refused. Every route command prints JSON.

**How it works.** A route uses better-ccflare's combos: a combo `cx-route-FAMILY` with one passthrough slot for the
account (the model asked for goes upstream unchanged), assigned to the family, with combos switched on. When the
account cannot serve (paused, rate limited, at its limit) the request goes to the normal pool; `--strict` sets the
gateway's combo fallback switch to block instead.

Before it changes anything, the route saves on the gateway host, in `~/.local/state/cx-route/`: the family's prior
assignment (`FAMILY.json`) and, for the first route, the combos switch and the fallback switch (`globals.json`). A
second run for the same family replaces the account and the timer and keeps the original snapshot. Ending a route
puts the family's assignment back and deletes its combo; the last route to end also puts the two switches back (as
values: a switch that was never set reads as set to its default afterwards).

The end is a systemd user timer on the gateway host (`systemd-run --user --unit cx-route-FAMILY`), which runs the
copy of claude.py that each route command leaves in `~/.local/state/cx-route/`, so it needs neither this machine nor
the mesh; it retries a failed restore twice. `--off` stops the timer and restores at once. A transient timer does not
survive a reboot of the gateway host: `cx claude route` then shows the route as `expired` with its timer `inactive`,
and `--off` ends it.

**Refusals.** A route changes nothing when:
- combos are off but another family has a combo assigned (turning combos on would also start that one);
- another family uses a combo and the route would flip the global fallback switch, or another route uses the other
  `--strict` setting;
- the gateway's *force account model* setting is on (it skips every combo, so the route would do nothing);
- with `--strict`, a gateway key scoped by `CCFLARE_API_KEY_ACCOUNT_ALLOWLIST` may not use the account (its requests
  for the family would all fail; without `--strict` they keep the normal pool, and the route says so);
- the family is on a `cx-route` combo whose snapshot is gone.

A route that fails half way undoes itself from the snapshot.

**The admin API.** better-ccflare's `/api` needs an admin key once any gateway key exists. The route never takes one
off the gateway host: inside the container it makes a short-lived admin key `cx-route-op` with the CLI, keeps it in a
mode-600 curl config there (never in argv or output), calls `http://127.0.0.1:$PORT/api/...` with curl, and deletes
the key when done. The calls: `GET /api/accounts`, `GET /api/families`, `PUT /api/families/FAMILY`
(`{"combo_id", "enabled"}`), `GET`/`POST /api/combos`, `GET`/`PUT`/`DELETE /api/combos/ID`,
`POST`/`DELETE /api/combos/ID/slots[/SLOT]`, and `GET`/`POST` `/api/config/combos-enabled`,
`/api/config/combo-session-fallback` (`{"enabled": bool}`) and `GET /api/config/force-account-model`.

The gateway host and container come from `claude.gateway` (the part before `docker exec`, and the container it
names); set `route_host = ["ssh", "gw-host"]` and `route_container = "better-ccflare"` in `[claude]` otherwise. The
host needs python3 and systemd with lingering for the user, and that user must be able to run `docker`.

## Tests

`python3 tests/mesh_util.py` covers lend, replace, revoke, a failed lend that undoes itself and `--expired`, against
a fake Cloudflare and a fake better-ccflare. It also runs `claude.sh` against a local stand-in for the Worker and the
gateway: the merge, the backup, mode 600, both routes, a single use, and no secret in its output.
The `ClaudeRoute` cases cover a route against a fake better-ccflare admin API and a fake systemd: snapshot, apply
and restore, a re-run that keeps the snapshot, `--off`, two routes and the global switches, the refusals (unknown and
ambiguous accounts, other families' combos, the fallback switch, scoped keys, force account model), a failed route
that undoes itself, the laptop side shipping and running the agent, and the in-container bridge against a fake CLI and
curl (the key only in a mode-600 curl config, deleted on exit).
`node tests/mesh_worker.mjs` covers the sealed storage, the served scripts, the single claim and revoke.
