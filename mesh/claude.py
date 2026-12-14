#!/usr/bin/env python3
"""cx claude: lend your Claude Code gateway to a teammate with one line (docs/claude.md).

    claude.py lend NAME [--hours H | --days D] [--mesh-only]   a gateway key, an Access service token and its
                                                               policy, and a single-use code with the one-liners
    claude.py revoke NAME | --expired                          disable the key, delete the token and the policy
    claude.py list                                             the lends, their state and expiry
    claude.py route [FAMILY --to ACCOUNT (--for D | --until HH:MM | --until-reset) [--strict] | FAMILY --off]
                                                               one model family to one gateway account for a while
Every command takes --json and --config PATH (the mesh config: its [claude] table configures the gateway, and the
mesh's Worker serves the codes). The teammate needs no cx: `curl -sL <mesh endpoint>/claude/<code>|sh`.
Stdlib only, next to mesh.py.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import re
import shlex
import subprocess
import sys
import time
import urllib.parse
from pathlib import Path

if __name__ == "__main__" and sys.argv[1:2] == ["route-agent"]:  # alone on the gateway host, without mesh.py
    Mesh = load_config = without_token = None  # type: ignore[assignment]

    class MeshError(Exception):  # type: ignore[no-redef]
        pass
else:
    from mesh import Mesh, MeshError, load_config, without_token

NAME_RE = re.compile(r"^[a-z0-9-]{1,40}$")
ANSI = re.compile(r"\x1b\[[0-9;]*m")
DEFAULTS = {"prefix": "cc-lend-", "days": 30, "code_hours": 24, "base_url": "", "mesh_url": "", "access_app": "", "gateway": []}
EXAMPLE = """[claude]
gateway = ["ssh", "gateway-host", "docker", "exec", "better-ccflare", "better-ccflare"]  # runs the better-ccflare CLI
base_url = "https://claude.example.org"   # the gateway behind Cloudflare Access (its Access app admits the lends)
mesh_url = ""                             # optional: the gateway on the mesh, e.g. "http://gateway.mesh.example.org:8081"
"""


def now() -> dt.datetime:
    return dt.datetime.now(dt.timezone.utc)


class Lends:
    def __init__(self, mesh: Mesh, run=subprocess.run):
        self.m, self.run = mesh, run
        c = {**DEFAULTS, **mesh.cfg.get("claude", {})}
        if not c["gateway"] or not (c["base_url"] or c["mesh_url"]):
            raise MeshError(f"add a [claude] table to {mesh.cfg['_path']}:\n{EXAMPLE}")
        self.c = c

    def say(self, msg: str) -> None:
        print(f"[claude] {msg}", file=self.m.out)

    # ---- the gateway (better-ccflare's own CLI)
    def gateway(self, *args: str) -> str:
        # The gateway command never needs the Cloudflare admin token, so it does not inherit it.
        r = self.run([*self.c["gateway"], *args], capture_output=True, text=True, timeout=90, env=without_token())
        out = ANSI.sub("", r.stdout + r.stderr)
        if r.returncode != 0 or "❌" in out or "Failed" in out:
            reason = next((l for l in out.splitlines() if "Failed" in l or "❌" in l or "rror" in l), f"exit {r.returncode}")
            raise MeshError(f"gateway {args[0]}: {re.sub(r'btr-[A-Za-z0-9_-]+', 'btr-…', reason.strip())}")
        return out

    def keys(self) -> dict[str, str]:
        """Gateway key name -> status (Active, Disabled ...)."""
        found, name = {}, None
        for line in self.gateway("--list-api-keys").splitlines():
            if m := re.match(r"^  (\S.*) \([A-Za-z0-9_-]+\)$", line):
                name = m.group(1)
            elif name and (m := re.match(r"^\s+Status:\s*(\S+)", line)):
                found[name] = m.group(1)
        return found

    def mint(self, key: str) -> str:
        if key in self.keys():  # a key's secret is shown only when generated: replace it to hand one out
            self.gateway("--delete-api-key", key)
        out = self.gateway("--generate-api-key", key)
        m = re.search(r"^Key:\s*(\S+)", out, re.M)
        if not m:
            raise MeshError("gateway --generate-api-key printed no key")
        return m.group(1)

    # ---- Cloudflare Access: the app in front of base_url, one service token and one app policy per lend
    def app(self) -> dict:
        want = self.c["access_app"] or urllib.parse.urlparse(self.c["base_url"]).hostname
        apps = self.m.cf("GET", "/access/apps?per_page=100") or []
        app = next((a for a in apps if a["id"] == want or (a.get("domain") or "").split("/")[0] == want), None)
        if not app:
            raise MeshError(f"no Access app for {want}; set claude.access_app to its id or domain")
        return app

    def access(self, full: str) -> tuple[dict, dict | None, dict | None]:
        app = self.app()
        pol = next((p for p in self.m.cf("GET", f"/access/apps/{app['id']}/policies") or [] if p["name"] == full), None)
        tok = next((t for t in self.m.cf("GET", f"/access/service_tokens?name={urllib.parse.quote(full)}&per_page=100") or [] if t["name"] == full), None)
        return app, pol, tok

    # ---- the commands
    def lend(self, name: str, hours: float | None = None, mesh_only: bool = False) -> dict:
        if not NAME_RE.match(name):
            raise MeshError("a lend name is lowercase letters, digits and -")
        if mesh_only and not self.c["mesh_url"]:
            raise MeshError("--mesh-only needs claude.mesh_url")
        if not mesh_only and not self.c["base_url"]:
            mesh_only = True
        hours = hours or self.c["days"] * 24
        full = self.c["prefix"] + name
        if self.revoke(name)["revoked"]:  # one lend per name: a new one replaces it
            self.say(f"{name} was lent already: replaced")
        expires = (now() + dt.timedelta(hours=hours)).replace(microsecond=0)
        try:
            key = self.mint(full)
            self.say(f"gateway key {full}")
            headers = []
            if not mesh_only:
                app, _, _ = self.access(full)
                tok = self.m.cf("POST", "/access/service_tokens", {"name": full, "duration": f"{max(1, round(hours))}h"})
                prec = max([p.get("precedence", 0) for p in self.m.cf("GET", f"/access/apps/{app['id']}/policies") or []] + [0]) + 1
                body = {"name": full, "decision": "non_identity", "include": [{"service_token": {"token_id": tok["id"]}}], "exclude": [], "require": [], "precedence": prec}
                self.m.cf("POST", f"/access/apps/{app['id']}/policies", body)
                headers = [f"CF-Access-Client-Id: {tok['client_id']}", f"CF-Access-Client-Secret: {tok['client_secret']}"]
                self.say(f"Access service token and policy {full} on {app.get('domain')}")
            bundle = {"base_url": "" if mesh_only else self.c["base_url"].rstrip("/"), "token": key, "headers": headers}
            d = self.m.worker_api("POST", "/v1/admin/claude", {
                "name": name, "bundle": bundle, "mesh_url": self.c["mesh_url"].rstrip("/"),
                "code_hours": self.c["code_hours"], "expires": expires.isoformat()})
        except BaseException:
            self.say("lend failed: undoing what it made")
            try:
                self.revoke(name)
            except Exception as e:  # noqa: BLE001
                self.say(f"undo incomplete ({e}); run `cx claude revoke {name}`")
            raise
        return {"name": name, "code": d["code"], "sh": d["sh"], "ps1": d["ps1"], "code_expires": d["code_expires"],
                "expires": expires.isoformat(), "route": "mesh" if mesh_only else ("mesh or access" if self.c["mesh_url"] else "access")}

    def revoke(self, name: str) -> dict:
        full, done = self.c["prefix"] + name, []
        if self.c["base_url"] or self.c["access_app"]:
            app, pol, tok = self.access(full)
            if pol:  # first: Access refuses to delete a token a policy names
                self.m.cf("DELETE", f"/access/apps/{app['id']}/policies/{pol['id']}", ok404=True)
                done.append("policy")
            if tok:
                self.m.cf("DELETE", f"/access/service_tokens/{tok['id']}", ok404=True)
                done.append("service token")
        if self.keys().get(full, "").lower() == "active":
            self.gateway("--disable-api-key", full)
            done.append("gateway key")
        if self.m.worker_api("POST", f"/v1/admin/claude/{name}/revoke").get("revoked"):
            done.append("code")
        return {"name": name, "revoked": done}

    def listing(self) -> dict[str, dict]:
        pre, keys = self.c["prefix"], self.keys()
        lends = {l["name"]: l for l in self.m.worker_api("GET", "/v1/admin/claude").get("lends", [])}
        for k, status in keys.items():
            if k.startswith(pre):
                lends.setdefault(k[len(pre):], {"name": k[len(pre):], "state": "untracked"})
        t = now().isoformat()
        for n, l in lends.items():
            l["key"] = keys.get(pre + n, "none")
            l["active"] = l["key"].lower() == "active" or l["state"] == "pending"
            l["expired"] = bool(l.get("expires")) and l["expires"] <= t
        return lends

    def expired(self) -> list[dict]:
        return [self.revoke(n) for n, l in self.listing().items() if l["expired"] and l["active"]]


# ---- cx claude route: every request of one model family to one gateway account, for a while (docs/claude.md#route)
# The laptop side (Routes) sends this file to the gateway host and runs `claude.py route-agent ...` there; the agent
# (RouteAgent) talks to better-ccflare's admin API from inside its container through BRIDGE, keeps the snapshot in
# ~/.local/state/cx-route on that host and arms the systemd user timer that restores it, so expiry needs no laptop.
FAMILIES = ("fable", "opus", "sonnet", "haiku")
ROUTE_DIR = "$HOME/.local/state/cx-route"
OP_KEY = "cx-route-op"
MAX_ROUTE_S = 31 * 86400
# Inside the container: a short-lived admin key (better-ccflare needs one for /api once any key exists), kept in a
# mode-600 curl config so it is never in argv or output, deleted again on exit. Then one request per three stdin
# lines (method, path, compact JSON body or empty), answered as `CXR <status> <bytes>` and the body.
BRIDGE = r"""set -u
umask 077
d=$(mktemp -d) || exit 1
cleanup() { better-ccflare --delete-api-key "$CX_OP" >/dev/null 2>&1; rm -rf "$d"; }
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
better-ccflare --delete-api-key "$CX_OP" >/dev/null 2>&1
better-ccflare --generate-api-key "$CX_OP" --admin 2>&1 | sed -n 's/^.*Key:[[:space:]]*\([^[:space:][:cntrl:]]*\).*$/\1/p' | head -n 1 > "$d/k"
if [ ! -s "$d/k" ]; then echo "CXR mint-failed 0"; exit 1; fi
printf 'header = "x-api-key: %s"\n' "$(cat "$d/k")" > "$d/c"
rm -f "$d/k"
echo "CXR ready 0"
while IFS= read -r m && IFS= read -r p && IFS= read -r b; do
  : > "$d/o"
  if [ -n "$b" ]; then
    printf '%s' "$b" > "$d/b"
    s=$(curl -sS -K "$d/c" -X "$m" -H 'content-type: application/json' --data-binary "@$d/b" -o "$d/o" -w '%{http_code}' "http://127.0.0.1:${PORT:-8080}$p" 2>/dev/null) || s=000
  else
    s=$(curl -sS -K "$d/c" -X "$m" -o "$d/o" -w '%{http_code}' "http://127.0.0.1:${PORT:-8080}$p" 2>/dev/null) || s=000
  fi
  echo "CXR $s $(wc -c < "$d/o" | tr -d ' ')"
  cat "$d/o"
done
"""


class Bridge:
    """better-ccflare's admin API from inside its container: `with Bridge(...) as api: api("GET", "/api/combos")`."""

    def __init__(self, container: str, argv: list[str] | None = None, popen=subprocess.Popen):
        self.argv = argv or ["docker", "exec", "-i", "-e", f"CX_OP={OP_KEY}", container, "sh", "-c", BRIDGE]
        self.popen, self.p = popen, None

    def __enter__(self):
        self.p = self.popen(self.argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        status, _ = self._head()
        if status != "ready":
            self.__exit__(None, None, None)
            raise MeshError("gateway: could not open the admin API (no short-lived admin key)")
        return self

    def _head(self) -> tuple[str, int]:
        line = self.p.stdout.readline().decode(errors="replace").split()
        if len(line) != 3 or line[0] != "CXR":
            raise MeshError("gateway: the admin API bridge stopped")
        return line[1], int(line[2])

    def __call__(self, method: str, path: str, body=None):
        data = "" if body is None else json.dumps(body, separators=(",", ":"))
        self.p.stdin.write(f"{method}\n{path}\n{data}\n".encode())
        self.p.stdin.flush()
        status, n = self._head()
        raw = self.p.stdout.read(n) if n else b""
        try:
            out = json.loads(raw) if raw else {}
        except ValueError:
            out = {}
        if not status.isdigit() or not 200 <= int(status) < 300:
            why = out.get("error") or out.get("message") if isinstance(out, dict) else None
            raise MeshError(f"gateway {method} {path}: {status} {str(why or '')[:200]}".rstrip())
        return out

    def __exit__(self, *exc):
        if self.p:
            try:
                self.p.stdin.close()
                self.p.wait(timeout=60)
            except Exception:  # noqa: BLE001
                self.p.kill()
            self.p.stdout.close()
            self.p = None


def data(r):
    return r.get("data", r) if isinstance(r, dict) else r


class RouteAgent:
    """Runs on the gateway host. `api(method, path, body)` is the admin API, `sh(argv)` runs systemctl and friends."""

    def __init__(self, api, state_dir: Path, container: str, sh=subprocess.run, clock=time.time, script: str | None = None):
        self.api, self.dir, self.container, self.sh, self.clock = api, Path(state_dir), container, sh, clock
        self.script = script or os.path.abspath(__file__)

    # ---- state on the gateway host: FAMILY.json per route, globals.json while any route is on
    def path(self, name: str) -> Path:
        return self.dir / f"{name}.json"

    def read(self, name: str):
        p = self.path(name)
        return json.loads(p.read_text()) if p.exists() else None

    def write(self, name: str, d: dict) -> None:
        self.dir.mkdir(parents=True, exist_ok=True)
        tmp = self.dir / f".{name}.json.tmp"
        tmp.write_text(json.dumps(d, indent=1))
        tmp.replace(self.path(name))

    def routes(self) -> list[str]:
        return [f for f in FAMILIES if self.path(f).exists()]

    def lock(self):
        import fcntl
        self.dir.mkdir(parents=True, exist_ok=True)
        f = open(self.dir / "lock", "w")
        fcntl.flock(f, fcntl.LOCK_EX)
        return f

    # ---- the timer: systemd-run --user, units cx-route-FAMILY.{timer,service}
    def systemctl(self, *args: str):
        env = {**os.environ}
        env.setdefault("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
        return self.sh(["systemctl", "--user", *args], capture_output=True, text=True, env=env)

    def disarm(self, family: str, own_service: bool = False) -> None:
        units = [f"cx-route-{family}.timer"] + ([] if own_service else [f"cx-route-{family}.service"])
        self.systemctl("stop", *units)
        self.systemctl("reset-failed", *units)

    def arm(self, family: str, seconds: int) -> None:
        env = {**os.environ}
        env.setdefault("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
        r = self.sh(["systemd-run", "--user", f"--unit=cx-route-{family}", f"--on-active={seconds}s",
                     "--timer-property=AccuracySec=1s", f"--description=cx claude route {family}: restore",
                     sys.executable or "python3", "-I", self.script, "route-agent", "restore", family,
                     "--container", self.container, "--by-timer"], capture_output=True, text=True, env=env)
        if r.returncode != 0:
            raise MeshError(f"systemd-run: {(r.stderr or r.stdout).strip()[:200] or f'exit {r.returncode}'}")

    def timer(self, family: str) -> str:
        r = self.systemctl("is-active", f"cx-route-{family}.timer")
        return (r.stdout or "").strip() or "inactive"

    # ---- the gateway
    def account(self, name: str) -> dict:
        accounts = data(self.api("GET", "/api/accounts")) or []
        hits = [a for a in accounts if a.get("id") == name or a.get("name") == name]
        if not hits:
            hits = [a for a in accounts if (a.get("name") or "").lower() == name.lower()]
        if not hits:
            raise MeshError(f"no gateway account named {name!r} (better-ccflare --list shows them)")
        if len(hits) > 1:
            raise MeshError(f"{len(hits)} gateway accounts match {name!r}: use the exact name")
        return hits[0]

    def families(self) -> dict[str, dict]:
        rows = {r["family"]: r for r in data(self.api("GET", "/api/families")) or []}
        return {f: {"combo_id": rows.get(f, {}).get("combo_id"), "enabled": bool(rows.get(f, {}).get("enabled"))} for f in FAMILIES}

    def scoped_keys_without(self, account_id: str) -> int:
        """Gateway keys the account-scope allowlist keeps off this account (their combo slot is skipped)."""
        r = self.sh(["docker", "exec", self.container, "printenv", "CCFLARE_API_KEY_ACCOUNT_ALLOWLIST"], capture_output=True, text=True)
        try:
            pol = json.loads(r.stdout) if r.returncode == 0 and r.stdout.strip() else {}
        except ValueError:
            pol = {}
        return sum(1 for ids in pol.values() if isinstance(ids, list) and account_id not in ids)

    # ---- the commands
    def status(self) -> dict:
        t, out = self.clock(), []
        for f in self.routes():
            s = self.read(f)
            out.append({"family": f, "account": s["account"]["name"], "until": s["until"], "strict": s["strict"],
                        "timer": self.timer(f), "expired": s["until_epoch"] <= t})
        return {"routes": out, "saved": self.read("globals")}

    def apply(self, family: str, name: str, until: float | None = None, until_reset: bool = False, strict: bool = False) -> dict:
        if family not in FAMILIES:
            raise MeshError(f"a family is one of {', '.join(FAMILIES)}")
        with self.lock():
            acct = self.account(name)
            if until_reset:
                reset = ((acct.get("usageData") or {}).get("five_hour") or {}).get("resets_at")
                if not reset:
                    raise MeshError(f"the gateway knows no 5-hour reset for {acct['name']} yet; use --for or --until")
                until = dt.datetime.fromisoformat(reset.replace("Z", "+00:00")).timestamp()
            seconds = int(round((until or 0) - self.clock()))
            if seconds < 60:
                raise MeshError("the route would end within a minute (or already did)")
            if seconds > MAX_ROUTE_S:
                raise MeshError("a route lasts at most 31 days")
            fams = self.families()
            combos = {c["id"]: c for c in data(self.api("GET", "/api/combos")) or []}
            combos_on = bool(self.api("GET", "/api/config/combos-enabled").get("enabled"))
            fb = self.api("GET", "/api/config/combo-session-fallback")
            if self.api("GET", "/api/config/force-account-model").get("enabled"):
                raise MeshError("the gateway's force account model setting is on, and it skips every combo: a route would do nothing")
            ours = {f for f in self.routes()} | {family}
            mine = self.read(family)
            saved = self.read("globals")
            cname = f"cx-route-{family}"
            if mine is None and combos.get(fams[family]["combo_id"], {}).get("name") == cname:
                raise MeshError(f"{family} is on {cname} but its snapshot is gone; reassign {family} in the dashboard, delete {cname}, then route again")
            others = [f for f in FAMILIES if f not in ours and fams[f]["enabled"] and combos.get(fams[f]["combo_id"], {}).get("enabled")]
            was_on = saved["combos_enabled"] if saved else combos_on
            if others and not was_on:
                raise MeshError(f"combos are off but {', '.join(others)} {'has' if len(others) == 1 else 'have'} a combo assigned: "
                                f"turning combos on for {family} would also start routing {'it' if len(others) == 1 else 'them'}. "
                                "Unassign those families (or turn combos on yourself) first")
            want_fb = not strict
            if others and bool(fb.get("enabled")) != want_fb:
                raise MeshError(f"the combo fallback switch is global and {', '.join(others)} use{'s' if len(others) == 1 else ''} a combo: "
                                f"{'--strict' if strict else 'a non-strict route'} would change how they fall back")
            clash = [f for f in self.routes() if f != family and self.read(f)["strict"] != strict]
            if clash:
                raise MeshError(f"{', '.join(clash)} is routed {'without' if strict else 'with'} --strict and the fallback switch is global")
            blocked = self.scoped_keys_without(acct["id"])
            if strict and blocked:
                raise MeshError(f"{blocked} scoped gateway key(s) may not use {acct['name']}: with --strict their {family} requests would all fail")
            # snapshot: the first route keeps the global switches, each route its own family; a re-run keeps both
            if not saved:
                saved = {"combos_enabled": combos_on, "combos_enabled_source": self.api("GET", "/api/config/combos-enabled").get("source"),
                         "fallback": bool(fb.get("enabled")), "fallback_source": fb.get("source"), "taken_at": self.clock()}
                self.write("globals", saved)
            until_iso = dt.datetime.fromtimestamp(self.clock() + seconds, dt.timezone.utc).replace(microsecond=0).isoformat()
            state = {"family": family, "account": {"id": acct["id"], "name": acct["name"]}, "strict": strict,
                     "until": until_iso, "until_epoch": self.clock() + seconds,
                     "prior": mine["prior"] if mine else fams[family], "combo": cname, "applied_at": self.clock()}
            self.write(family, state)
            try:
                combo = next((c for c in combos.values() if c["name"] == cname), None)
                cid = combo["id"] if combo else data(self.api("POST", "/api/combos", {"name": cname, "description": f"cx claude route {family}; restored at {until_iso}"}))["id"]
                slots = data(self.api("GET", f"/api/combos/{cid}")).get("slots") or []
                if [(s["account_id"], s.get("model") or "", bool(s.get("enabled", True))) for s in slots] != [(acct["id"], "", True)]:
                    for s in slots:
                        self.api("DELETE", f"/api/combos/{cid}/slots/{s['id']}")
                    self.api("POST", f"/api/combos/{cid}/slots", {"account_id": acct["id"]})
                if combo and not combo.get("enabled"):
                    self.api("PUT", f"/api/combos/{cid}", {"enabled": True})
                self.api("PUT", f"/api/families/{family}", {"combo_id": cid, "enabled": True})
                if not combos_on:
                    if not self.api("POST", "/api/config/combos-enabled", {"enabled": True}).get("effective", True):
                        raise MeshError("the gateway did not turn combos on")
                if bool(fb.get("enabled")) != want_fb:
                    self.api("POST", "/api/config/combo-session-fallback", {"enabled": want_fb})
                self.disarm(family)
                self.arm(family, seconds)
            except BaseException:
                try:
                    self._restore(family)
                except Exception as e:  # noqa: BLE001
                    raise MeshError(f"route failed and the undo is incomplete ({e}); run `cx claude route {family} --off`") from None
                raise
        warn = []
        if acct.get("paused"):
            warn.append(f"{acct['name']} is paused: {family} keeps the {'normal pool' if want_fb else 'block'} until it resumes")
        if blocked:
            warn.append(f"{blocked} scoped gateway key(s) may not use {acct['name']}; their {family} requests keep the normal pool")
        return {"family": family, "account": acct["name"], "until": until_iso, "seconds": seconds, "strict": strict,
                "fallback": "block" if strict else "pool", "replaced": mine is not None, "combo": cname,
                "prior": state["prior"], "saved": saved, "warnings": warn}

    def restore(self, family: str, by_timer: bool = False) -> dict:
        if family not in FAMILIES:
            raise MeshError(f"a family is one of {', '.join(FAMILIES)}")
        tries = 3 if by_timer else 1
        for n in range(tries):
            try:
                with self.lock():
                    self.disarm(family, own_service=by_timer)
                    return self._restore(family)
            except MeshError:
                if n == tries - 1:
                    raise
                time.sleep(20)
        raise AssertionError

    def _restore(self, family: str) -> dict:
        s = self.read(family)
        if s is None:
            return {"family": family, "restored": [], "note": "no route"}
        done = []
        prior = s["prior"]
        self.api("PUT", f"/api/families/{family}", {"combo_id": prior["combo_id"], "enabled": bool(prior["enabled"])})
        done.append("family")
        for c in data(self.api("GET", "/api/combos")) or []:
            if c["name"] == s["combo"]:
                self.api("DELETE", f"/api/combos/{c['id']}")
                done.append("combo")
        self.path(family).unlink()
        g = self.read("globals")
        if g and not self.routes():  # the last route puts the global switches back
            self.api("POST", "/api/config/combos-enabled", {"enabled": bool(g["combos_enabled"])})
            self.api("POST", "/api/config/combo-session-fallback", {"enabled": bool(g["fallback"])})
            self.path("globals").unlink()
            done.append("switches")
        return {"family": family, "account": s["account"]["name"], "restored": done, "prior": prior}


def agent_main(argv: list[str], bridge=Bridge, sh=subprocess.run) -> int:
    ap = argparse.ArgumentParser(prog="claude.py route-agent")
    ap.add_argument("op", choices=["status", "apply", "restore"])
    ap.add_argument("family", nargs="?")
    ap.add_argument("--container", required=True)
    ap.add_argument("--to")
    ap.add_argument("--until-epoch", type=float)
    ap.add_argument("--until-reset", action="store_true")
    ap.add_argument("--strict", action="store_true")
    ap.add_argument("--by-timer", action="store_true")
    ap.add_argument("--state-dir", default=os.path.expanduser("~/.local/state/cx-route"))
    a = ap.parse_args(argv)
    try:
        if a.op != "status" and a.family not in FAMILIES:
            raise MeshError(f"a family is one of {', '.join(FAMILIES)}")
        if a.op == "status":
            d = RouteAgent(None, Path(a.state_dir), a.container, sh=sh).status()
        else:
            with bridge(a.container) as api:
                ag = RouteAgent(api, Path(a.state_dir), a.container, sh=sh)
                d = ag.apply(a.family, a.to, a.until_epoch, a.until_reset, a.strict) if a.op == "apply" else ag.restore(a.family, a.by_timer)
        print(json.dumps(d, separators=(",", ":")))
        return 0
    except (MeshError, OSError, ValueError, subprocess.TimeoutExpired) as e:
        print(json.dumps({"error": str(e)}, separators=(",", ":")))
        return 1


def parse_duration(s: str) -> float:
    m = re.fullmatch(r"(?:(\d+)d)?(?:(\d+)h)?(?:(\d+)m)?(?:(\d+)s)?", s.strip())
    if not s.strip() or not m or not any(m.groups()):
        raise MeshError("a duration is like 90m, 2h, 1h30m or 1d")
    d, h, mi, se = (int(x or 0) for x in m.groups())
    return d * 86400 + h * 3600 + mi * 60 + se


def until_clock(hhmm: str, now_local: dt.datetime | None = None) -> float:
    m = re.fullmatch(r"([01]?\d|2[0-3]):([0-5]\d)", hhmm.strip())
    if not m:
        raise MeshError("--until takes HH:MM (local time)")
    n = now_local or dt.datetime.now().astimezone()
    t = n.replace(hour=int(m.group(1)), minute=int(m.group(2)), second=0, microsecond=0)
    return (t if t > n else t + dt.timedelta(days=1)).timestamp()


class Routes:
    """The laptop side: ships this file to the gateway host and runs the route agent there."""

    def __init__(self, claude_cfg: dict, run=subprocess.run, script: str | None = None):
        c = {**DEFAULTS, **claude_cfg}
        gw = list(c["gateway"])
        if not gw:
            raise MeshError(f"add a [claude] table with gateway = [...] to the mesh config:\n{EXAMPLE}")
        host, container = c.get("route_host"), c.get("route_container")
        if host is None or not container:
            i = next((i for i in range(len(gw) - 1) if gw[i] == "docker" and gw[i + 1] == "exec"), None)
            if i is None:
                raise MeshError("claude.gateway does not run `docker exec`: set claude.route_host and claude.route_container")
            rest, j = gw[i + 2:], 0
            while j < len(rest) and rest[j].startswith("-"):
                j += 2 if rest[j] in ("-u", "--user", "-e", "--env", "-w", "--workdir") else 1
            host = gw[:i] if host is None else host
            container = container or (rest[j] if j < len(rest) else "")
        if not container:
            raise MeshError("no container in claude.gateway: set claude.route_container")
        self.host, self.container, self.run = list(host), container, run
        self.script = script if script is not None else Path(__file__).read_text()

    def agent(self, *args: str) -> dict:
        cmd = (f'd="{ROUTE_DIR}"; mkdir -p "$d" && cat > "$d/.claude.py.new" && mv "$d/.claude.py.new" "$d/claude.py" && '
               f'exec python3 -I "$d/claude.py" route-agent ' + " ".join(shlex.quote(a) for a in [*args, "--container", self.container]))
        argv = [*self.host, cmd] if self.host else ["sh", "-c", cmd]
        r = self.run(argv, input=self.script, capture_output=True, text=True, timeout=300, env=without_token() if without_token else None)
        line = next((l for l in reversed((r.stdout or "").splitlines()) if l.startswith("{")), None)
        if line is None:
            raise MeshError(f"route agent: {(r.stderr or '').strip()[-200:] or f'exit {r.returncode}'}")
        d = json.loads(line)
        if "error" in d:
            raise MeshError(d["error"])
        return d

    def status(self) -> dict:
        return self.agent("status")

    def on(self, family: str, account: str, until: float | None = None, until_reset: bool = False, strict: bool = False) -> dict:
        args = ["apply", family, "--to", account] + (["--until-reset"] if until_reset else ["--until-epoch", f"{until:.0f}"])
        return self.agent(*args, *(["--strict"] if strict else []))

    def off(self, family: str) -> dict:
        return self.agent("restore", family)


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if argv[:1] == ["route-agent"]:  # on the gateway host, sent there by `route`
        return agent_main(argv[1:])
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--config", default=argparse.SUPPRESS)
    common.add_argument("--json", action="store_true", default=argparse.SUPPRESS)
    ap = argparse.ArgumentParser(prog="cx claude", description=__doc__.split("\n\n")[0], parents=[common])
    sp = ap.add_subparsers(dest="cmd", required=True)
    le = sp.add_parser("lend", parents=[common], help="a gateway key, Access token and policy, and a one-line code")
    le.add_argument("name")
    g = le.add_mutually_exclusive_group()
    g.add_argument("--hours", type=float)
    g.add_argument("--days", type=float)
    le.add_argument("--mesh-only", action="store_true", help="no Access token: the gateway only over the mesh")
    rv = sp.add_parser("revoke", parents=[common], help="disable the key, delete the token and the policy")
    rv.add_argument("name", nargs="?")
    rv.add_argument("--expired", action="store_true", help="every lend past its expiry")
    sp.add_parser("list", parents=[common], help="the lends")
    ro = sp.add_parser("route", parents=[common], help="one model family to one gateway account for a while (status without FAMILY)")
    ro.add_argument("family", nargs="?", choices=FAMILIES)
    ro.add_argument("--to", metavar="ACCOUNT", help="the gateway account, by name")
    w = ro.add_mutually_exclusive_group()
    w.add_argument("--for", dest="for_", metavar="DURATION", help="90m, 2h, 1h30m, 1d")
    w.add_argument("--until", metavar="HH:MM", help="local time, today or tomorrow")
    w.add_argument("--until-reset", action="store_true", help="until the account's 5-hour usage window resets")
    w.add_argument("--off", action="store_true", help="put back what the route replaced, now")
    ro.add_argument("--strict", action="store_true", help="when the account cannot serve, block instead of using the pool")
    a = ap.parse_args(argv)
    a.config, a.json = getattr(a, "config", None), getattr(a, "json", False)
    if a.cmd == "route":
        try:
            R = Routes(load_config(a.config).get("claude", {}))
            if not a.family:
                if a.to or a.off or a.for_ or a.until or a.until_reset or a.strict:
                    raise MeshError("route FAMILY --to ACCOUNT ..., or route FAMILY --off")
                d = R.status()
            elif a.off:
                if a.to or a.strict:
                    raise MeshError("--off takes no --to or --strict")
                d = R.off(a.family)
            else:
                if not a.to:
                    raise MeshError(f"route {a.family} --to ACCOUNT, or route {a.family} --off")
                if not (a.for_ or a.until or a.until_reset):
                    raise MeshError("say how long: --for DURATION, --until HH:MM or --until-reset")
                until = None if a.until_reset else (time.time() + parse_duration(a.for_) if a.for_ else until_clock(a.until))
                d = R.on(a.family, a.to, until, a.until_reset, a.strict)
            print(json.dumps(d, indent=1))
            return 0
        except (MeshError, subprocess.TimeoutExpired) as e:
            print(json.dumps({"error": str(e)}))
            print(f"[claude] error: {e}", file=sys.stderr)
            return 1
    try:
        L = Lends(Mesh(load_config(a.config)))
        if a.cmd == "lend":
            d = L.lend(a.name, a.hours or (a.days * 24 if a.days else None), a.mesh_only)
            if a.json:
                print(json.dumps(d, indent=1))
            else:
                print(f"Send this to {a.name} (single use, until {d['code_expires'][:16]}Z):\n"
                      f"  Linux/macOS:  {d['sh']}\n  Windows:      {d['ps1']}\n"
                      f"lend until {d['expires'][:16]}Z, route {d['route']}; end it with: cx claude revoke {a.name}")
        elif a.cmd == "revoke":
            if bool(a.name) == a.expired:
                raise MeshError("revoke NAME, or revoke --expired")
            d = {"revoked": L.expired()} if a.expired else L.revoke(a.name)
            if a.json:
                print(json.dumps(d, indent=1))
            elif a.expired:
                print("\n".join(f"{r['name']}: {', '.join(r['revoked']) or 'nothing'}" for r in d["revoked"]) or "no expired lends")
            else:
                print(f"{a.name}: {', '.join(d['revoked']) or 'nothing to revoke'}")
        else:
            d = L.listing()
            if a.json:
                print(json.dumps(list(d.values()), indent=1))
            for n, l in sorted(d.items()) if not a.json else []:
                exp = (l.get("expires") or "")[:16]
                print(f"{n:24} {l['state']:12} key {l['key']:9} {'until ' + exp + 'Z' if exp else ''}{' EXPIRED' if l['expired'] and l['active'] else ''}"
                      f"{'  claimed ' + l['claimed'][:16] + 'Z' if l.get('claimed') else ''}")
        return 0
    except (MeshError, subprocess.TimeoutExpired) as e:
        if a.json:
            print(json.dumps({"error": str(e)}))
        print(f"[claude] error: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
