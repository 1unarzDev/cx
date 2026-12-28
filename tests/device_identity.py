#!/usr/bin/env python3
"""Whose record `cx add` changes, when a robot lies about itself or passes logins on to another device.

usage: device_identity.py BINARY

    viewer --- mesh 100.96.0.0/24 --- hub        both core devices; the hub has two addresses there
    viewer --- lan 192.168.9.0/24 --- robot
    hub ------ field 192.168.8.0/24 - robot      so the robot can pass a connection on to the hub

Real sshd and `cx add` on machines of their own (tests/machines.py):
- a robot that says it is the hub, by machine id or by host name, changes nothing of the hub's,
  also when it passes on to the hub the one login that follows, or every login;
- nor when ssh keeps the hub's key for the robot's address beside the robot's own, or does not
  insist on the key it keeps;
- one with the hub's host name gets a name of its own, and the user hears which entry is the hub;
- when a robot passes every login on and the hub's entry moves, cx says so and how to put it back,
  and not to make that entry one-way;
- the hub itself keeps its record at a new address, also with a key cx pinned or a HostKeyAlias
  of the user's, and after a reinstall at its old one.
"""
import json
import pathlib
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from machines import ACCOUNT, HOME, Machine, enter, identity, sh, wire  # noqa: E402

enter()

# What answers on the robot's port 22: `plan` says where the next connection goes, "own" (its sshd),
# "hub" (every one to the hub) or "hub-once"; "hub-after-helper" is that for the login after cx's helper's.
PROXY = r'''
import os, pathlib, socket, threading
plan = pathlib.Path(os.environ["HOME"], "plan")
server = socket.create_server(("", 22))
def pump(a, b):
    try:
        while (data := a.recv(65536)):
            b.sendall(data)
    except OSError:
        pass
    try:
        b.shutdown(socket.SHUT_WR)
    except OSError:
        pass
print("up", flush=True)
while True:
    client, _ = server.accept()
    now = plan.read_text()
    if now == "hub-once":
        plan.write_text("own")
    there = ("192.168.8.1", 22) if now in ("hub", "hub-once") else ("127.0.0.1", 2222)
    print(now, flush=True)
    to = socket.create_connection(there)
    for a, b in ((client, to), (to, client)):
        threading.Thread(target=pump, args=(a, b), daemon=True).start()
'''
# Every command of a login: cx is there already, so its installer has nothing to do.
FORCE = r'''#!/bin/sh
case $SSH_ORIGINAL_COMMAND in
*CX_ENROLL_MINIMAL*) cat >/dev/null; exit 0 ;;
*"cx helper"*) [ "$(cat "$HOME/plan" 2>/dev/null)" != hub-after-helper ] || printf hub-once >"$HOME/plan" ;;
esac
exec sh -c "$SSH_ORIGINAL_COMMAND"
'''
HUB, HUB_NEW, ROBOT = (f"{ACCOUNT}@{a}" for a in ("100.96.0.2", "100.96.0.12", "192.168.9.5"))
STRICT = {"own": "", "accept-new": "    StrictHostKeyChecking accept-new\n", "no": "    StrictHostKeyChecking no\n"}


def forced(machine, port=22):
    (machine.home / "force").write_text(FORCE)
    (machine.home / "force").chmod(0o755)
    machine.serve(port, f"ForceCommand {HOME}/force\n")


class Case:
    """One `cx add` on the viewer, from the same start: the hub on its list as a core device."""

    def __init__(self, keys_at_robot, checking="own", pinned=False, config=""):
        for process in pathlib.Path("/proc").glob("[0-9]*/comm"):
            # (No connection cx still shares from the case before.)
            try:
                if process.read_text() == "ssh\n":
                    subprocess.run(["kill", "-9", process.parent.name], stderr=subprocess.DEVNULL)
            except OSError:
                pass
        subprocess.run(["rm", "-rf", str(viewer.home / ".local/state/cx")], check=True)
        (viewer.home / ".local/state/cx").mkdir(mode=0o700)
        (viewer.home / ".ssh/authorized_keys").write_text(viewer.user_key)
        viewer.knows({"hub"}, hub=HUB)
        (viewer.home / ".ssh/known_hosts").write_text(
            f"100.96.0.2 {hub.host_key}\n" + "".join(f"192.168.9.5 {k}\n" for k in keys_at_robot))
        (viewer.home / ".ssh/config").write_text(config + "Host *\n" + STRICT[checking])
        if pinned:
            # As core sync leaves it: the hub's own key, and one of the hub's for logins.
            request = json.dumps(dict(version=1, id="pin", op=dict(op="peer_configure", args=dict(
                peer=viewer.state("devices.json")[1], host_key=hub.host_key,
                client_key=" ".join(hub.user_key.split()[:2]), authorize=True))))
            answer = viewer.cx("helper", stdin=f"CX1 {len(request)}\n{request}").stdout
            assert '"configured":true' in answer, answer
            hub.lets_in((viewer.home / ".local/state/cx/peer-ssh/id_ed25519.pub").read_text())
        self.before = self.of_hub()

    @staticmethod
    def of_hub():
        """What the viewer has of the hub: its record, its posture and the keys that let it in."""
        record = [d for d in viewer.state("devices.json") if d["id"] == identity("hub")]
        policy = viewer.state("device-policies.json")["devices"].get(identity("hub"))
        pins = viewer.home / ".local/state/cx/peer-ssh/peers.json"
        return (record, policy and policy["access"], pins.exists() and pins.read_text(),
                (viewer.home / ".ssh/authorized_keys").read_text())

    def add(self, *args, plan="own"):
        (robot.home / "plan").write_text(plan)
        r = viewer.cx("add", *args, code=None, timeout=300)
        self.said = r.stdout + r.stderr
        self.code = r.returncode
        return self

    def nothing_of_the_hub_changed(self):
        now = self.of_hub()
        assert now == self.before, (self.said, now, self.before)

    def refused(self, why):
        assert self.code != 0 and why in self.said, (self.code, self.said)
        self.nothing_of_the_hub_changed()
        assert [d["name"] for d in viewer.state("devices.json")] == ["viewer", "hub"], self.said


def is_called(machine, name, machine_id):
    """What a machine says of itself."""
    (machine.home / ".etc/machine-id").write_text(machine_id.split(":")[0] + "\n")
    sh("nsenter", "-t", machine.pid, "-u", "python3", "-c", f"import socket; socket.sethostname({name!r})")


with tempfile.TemporaryDirectory(prefix="cx-identity-", ignore_cleanup_errors=True) as temporary:
    root = pathlib.Path(temporary).resolve()
    machines = viewer, hub, robot = [Machine(root, name) for name in ("viewer", "hub", "robot")]
    proxy = None
    try:
        wire(viewer, "mesh", ["100.96.0.1/24"], hub, "mesh", ["100.96.0.2/24", "100.96.0.12/24"])
        wire(viewer, "lan", ["192.168.9.1/24"], robot, "eth0", ["192.168.9.5/24"])
        wire(hub, "field", ["192.168.8.1/24"], robot, "eth1", ["192.168.8.5/24"])
        for m in (viewer, hub, robot):
            m.lets_in(viewer.user_key)
        forced(hub)
        forced(robot, 2222)
        (robot.home / "proxy.py").write_text(PROXY)
        (robot.home / "plan").write_text("own")
        proxy = subprocess.Popen(robot.command(["python3", f"{HOME}/proxy.py"]), stdout=subprocess.PIPE, text=True)
        assert proxy.stdout.readline() == "up\n"

        # It says it is the hub, and passes on the first login after that: if cx then asked for the
        # hub's key, it would get it.
        claims = {"id": ("robot", identity("hub")), "name": ("hub", identity("robot"))}
        for claim, said in claims.items():
            is_called(robot, *said)
            for plan in ("own", "hub-after-helper"):
                for posture in (["--one-way"], []) if (claim, plan) == ("id", "hub-after-helper") else (["--one-way"],):
                    case = Case([robot.host_key]).add(*posture, ROBOT, plan=plan)
                    if claim == "id":
                        case.refused("host key")
                        continue
                    # By its name and account it is another device, as robots of one kind are.
                    case.nothing_of_the_hub_changed()
                    listed = {d["name"]: (d["id"], d["target"]) for d in viewer.state("devices.json") if d["target"]}
                    assert listed == {"hub": (identity("hub"), HUB), "hub-2": (identity("robot"), ROBOT)}, (case.said, listed)
                    assert "hub-2" in case.said and HUB in case.said and "cx device remove hub" in case.said, case.said
                    viewer.cx("device", "remove", "hub-2")
                    case.nothing_of_the_hub_changed()

        # It passes everything on, from the first login: what answers is the hub, and shows its key.
        for pinned in (False, True):
            Case([hub.host_key], pinned=pinned).add("--one-way", ROBOT, plan="hub").refused("core device")
        # Without --one-way the hub's entry moves. What cx says then must not cost the hub its login here.
        for access in ("core", "directed"):
            case = Case([hub.host_key])
            viewer.knows({"hub"} if access == "core" else set(), hub=HUB)
            case.add(ROBOT, plan="hub")
            record, now, _, _ = case.of_hub()
            assert case.code == 0 and now == access and [d["target"] for d in record] == [ROBOT], case.said
            back = f"cx device edit hub {HUB}"
            assert back in case.said and "--one-way" not in case.said, case.said
            viewer.cx(*back.split()[1:])
            record, now, _, _ = case.of_hub()
            assert now == access and [d["target"] for d in record] == [HUB], record

        # ssh kept the hub's key for the robot's address, from a login the robot passed on, and does not
        # insist on it now...
        is_called(robot, *claims["id"])
        Case([hub.host_key], checking="no").add("--one-way", ROBOT).refused("host key")
        # ...or has the robot's own key beside it, one of another type.
        robot.sshd.kill()
        robot.sshd.wait()
        robot.new_host_key("ecdsa")
        forced(robot, 2222)
        for pinned in (False, True):
            Case([hub.host_key, robot.host_key], pinned=pinned).add("--one-way", ROBOT).refused("host key")

        # The hub itself at another address: its record moves there, and it stays a core device.
        alias = "".join(f"Host {n}\n    HostName {a}\n    User {ACCOUNT}\n    HostKeyAlias hub-key\n"
                        for n, a in (("hub-mesh", "100.96.0.2"), ("hub-lan", "100.96.0.12")))
        # (ssh learns a device's other host keys once it is logged in; cx pins only one.)
        sh("ssh-keygen", "-q", "-t", "ecdsa", "-N", "", "-f", str(root / "second"))
        second = " ".join((root / "second.pub").read_text().split()[:2])
        for new, options in ((HUB_NEW, {}), (HUB_NEW, dict(pinned=True)), ("hub-lan", dict(config=alias))):
            case = Case([], checking="accept-new", **options)
            if options.get("pinned"):
                with (viewer.home / ".ssh/known_hosts").open("a") as f:
                    f.writelines(f"{a} {k}\n" for a, k in (("100.96.0.2", second), ("100.96.0.12", second),
                                                           ("100.96.0.12", hub.host_key)))
            if new != HUB_NEW:
                viewer.knows({"hub"}, hub="hub-mesh")
                (viewer.home / ".ssh/known_hosts").write_text(f"hub-key {hub.host_key}\n")
            case.add(new)
            record, access, _, _ = case.of_hub()
            assert case.code == 0 and access == "core" and [d["target"] for d in record] == [new], case.said
            assert f"and is at {new} now" in case.said, case.said
            assert len(viewer.state("devices.json")) == 2, case.said

        # Set up anew at its old address: another machine id and host key, the user forgot the old key.
        case = Case([], checking="accept-new")
        is_called(hub, "hub", identity("hub-anew"))
        hub.sshd.kill()
        hub.sshd.wait()
        hub.new_host_key()
        forced(hub)
        (viewer.home / ".ssh/known_hosts").write_text("")
        case.add(HUB)
        listed = [(d["id"], d["target"]) for d in viewer.state("devices.json") if d["target"]]
        assert case.code == 0 and listed == [(identity("hub-anew"), HUB)], (case.said, listed)
        assert viewer.state("device-policies.json")["devices"][identity("hub-anew")]["access"] == "core", case.said
    finally:
        if proxy:
            proxy.kill()
        for m in machines:
            m.stop()
print(json.dumps(dict(result="PASS")))
