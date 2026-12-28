#!/usr/bin/env python3
"""Disposable three-helper core mesh bootstrap regression.

Real helpers create managed keys and persist configuration under separate HOME
and state roots. The SSH executable is a deterministic, framed transport fixture;
no network, installed helper, personal trust or configuration is touched.
Also: `cx add` one-way and core beside running syncs, what it says is still pending, and
the addresses other devices are given while an SSH config picks NAME.local at home.
"""
import base64
import concurrent.futures
import fcntl
import json
import os
import pathlib
import pty
import select
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time


BINARY = str(pathlib.Path(sys.argv[1]).resolve())
MACHINE = pathlib.Path("/etc/machine-id").read_text().strip()
HOST_PUBLIC = pathlib.Path("/etc/ssh/ssh_host_ed25519_key.pub").read_text().split()
UNRELATED_KEY = (" ".join(HOST_PUBLIC[:2]) + " fixture-unrelated").encode()
ADDRESSES = json.loads(subprocess.check_output(["ip", "-j", "address", "show", "scope", "global"], text=True))
LOCAL_ADDRESS = next(a["local"] for interface in ADDRESSES for a in interface.get("addr_info", [])
                     if a.get("family") == "inet")
PEERS = {
    "ironbridge": ("tester", LOCAL_ADDRESS),
    "concerto": ("carol", "concerto.example"),
    "thistledown": ("bob", "thistledown.example"),
    "robot": ("robot", "robot.example"),
}
# Each device's own address on the mesh; "" for a device on none (the default here).
MESH = {"ironbridge": "100.96.0.1", "concerto": "100.96.0.2", "thistledown": "100.96.0.3"}


SSH_WRAPPER = r'''#!/usr/bin/env python3
import base64,json,os,pathlib,subprocess,sys,time
root=pathlib.Path(os.environ['CX_MESH_FIXTURE'])
peers=json.loads(os.environ['CX_MESH_PEERS'])
args=sys.argv[1:]
mesh=json.loads(os.environ['CX_MESH_ADDRESSES'])
def names(name):
    """Every target that reaches this device: alias, resolved, at home, by its mesh address."""
    account,host=peers[name]
    return [name]+[account+'@'+h for h in (host,name+'.local',name+'.mesh.example',mesh.get(name) or host)]
if '-G' in args and os.environ['CX_MESH_SSH_CONFIG']:
    os.execv(os.environ['CX_MESH_REAL_SSH'],['ssh','-F',os.environ['CX_MESH_SSH_CONFIG'],*args])
if '-G' in args:
    target=args[-1]
    for name,(account,host) in peers.items():
        if target in names(name):
            host=host if target==name else target.split('@')[1]
            print('hostname '+host+'\nuser '+account+'\nport 22\nstricthostkeychecking ask')
            print('userknownhostsfile '+str(root/'trust')+'\nglobalknownhostsfile /dev/null');sys.exit(0)
    raise AssertionError('unknown fixture resolver target')
assert 'ForwardAgent=no' in args,'credentials must never be forwarded'
if args[-1]!='exec ~/.local/bin/cx helper':
    # `cx add` installs: the platform check, the enrollment script, the tmux check. The shared
    # connection it starts (-N) is refused, so every step comes here by itself.
    if '-N' in args or args[-1] in ('exit 0','true') or '-O' in args:sys.exit(255)
    name=next(name for name in peers if args[-2] in names(name))
    if args[-1]=='uname -sm; id -un':print('Linux '+os.uname().machine);print(peers[name][0]);sys.exit(0)
    assert 'CX_ENROLL_MINIMAL=1' in args[-1] or 'tmux -V' in args[-1],args[-1]
    env=dict(os.environ,HOME=str(root/name/'home'))
    sys.exit(subprocess.call(['/bin/sh','-c',args[-1]],env=env))
assert 'BatchMode=yes' in args,'core sync must never prompt for SSH authentication'
target=args[-2]
endpoint=None
for name in peers:
    if target in names(name):endpoint=name;break
assert endpoint is not None,'unknown fixture SSH endpoint'
with (root/'connections.jsonl').open('a') as log:
    log.write(json.dumps(dict(source=os.environ['CX_MESH_ORIGIN'],target=endpoint,args=args,pid=os.getpid()))+'\n')
if target=='ironbridge' and os.environ['CX_MESH_ORIGIN']!='ironbridge' and os.environ['CX_MESH_MODE']=='stale-alias':
    sys.stderr.write('Could not resolve hostname ironbridge\n');sys.exit(255)
if '@100.' in target and os.environ['CX_MESH_MODE']=='mesh-down':
    sys.stderr.write('Connection timed out\n');sys.exit(255)
if endpoint=='thistledown' and os.environ['CX_MESH_MODE']=='offline':
    sys.stderr.write('No route to host\n');sys.exit(255)
account=peers[endpoint][0]
env=dict(os.environ,HOME=str(root/endpoint/'home'),XDG_STATE_HOME=str(root/endpoint/'state'),
         USER=account,CX_MESH_ORIGIN=endpoint,CX_TEST_MESH_ADDRESS=mesh.get(endpoint,''),
         SSH_CONNECTION=peers['ironbridge'][1]+' 40000 '+peers['ironbridge'][1]+' 22')
child=subprocess.Popen([os.environ['CX_MESH_BINARY'],'helper'],env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,umask=0o002)
def read(stream):
    header=stream.readline()
    if not header:return None
    prefix,size=header.split();assert prefix==b'CX1'
    size=int(size);assert 0<=size<=1048576
    payload=stream.read(size);assert len(payload)==size
    assert b'PRIVATE KEY' not in payload,'private key crossed SSH helper protocol'
    return json.loads(payload)
def write(stream,value):
    payload=json.dumps(value).encode();stream.write(b'CX1 '+str(len(payload)).encode()+b'\n'+payload);stream.flush()
try:
    while True:
        request=read(sys.stdin.buffer)
        if request is None:break
        with (root/'requests.jsonl').open('a') as log:
            log.write(json.dumps(dict(source=os.environ['CX_MESH_ORIGIN'],target=endpoint,op=request['op']['op'],pid=os.getpid()))+'\n')
        if request['op']['op'] not in ('info','peer_identity','peer_configure','peer_enroll','peer_authorize'):
            # UI observers are outside bootstrap scope. Return empty metadata
            # without asking real helpers to inspect unrelated host sessions.
            write(sys.stdout.buffer,dict(version=1,id=request['id'],result=[],error=None))
            continue
        if endpoint=='robot' and request['op']['op']!='info':
            raise AssertionError('Directed device received bootstrap mutation')
        if (os.environ['CX_MESH_MODE']=='reverse-barrier' and endpoint=='ironbridge'
                and os.environ['CX_MESH_ORIGIN']=='concerto' and request['op']['op']=='info'):
            (root/'barrier-reached').touch()
            deadline=time.monotonic()+15
            while not (root/'barrier-release').exists():
                assert time.monotonic()<deadline,'reverse-probe barrier timed out'
                time.sleep(.01)
        write(child.stdin,request);response=read(child.stdout)
        if endpoint=='robot' and request['op']['op']=='info' and (root/'says.json').exists():
            response['result'].update(json.loads((root/'says.json').read_text()))
        if request['op']['op']=='peer_enroll' and response.get('error'):
            with (root/'errors.jsonl').open('a') as log:
                log.write(json.dumps(dict(target=endpoint,error=response['error']))+'\n')
        if endpoint=='concerto' and os.environ['CX_MESH_MODE']=='changed-host-key' and request['op']['op']=='peer_identity':
            fields=response['result']['host_key'].split()
            raw=bytearray(base64.b64decode(fields[1]));raw[-1]^=1
            fields[1]=base64.b64encode(raw).decode()
            response['result']['host_key']=' '.join(fields)
        write(sys.stdout.buffer,response)
finally:
    child.stdin.close();child.terminate();child.wait(timeout=3)
'''


def device(name, local=False):
    account, host = PEERS[name]
    return dict(id="local" if local else f"{MACHINE}:{account}",
                name=f"fixture-local-{name}" if local else name,
                target=None if local else name, account=account, host=host,
                status="unknown", observed_at=0)


class Fixture:
    def __init__(self, root):
        self.root = root
        self.mesh = {}
        self.ssh_config = ""
        tools = root / "tools"
        tools.mkdir()
        wrapper = tools / "ssh"
        wrapper.write_text(SSH_WRAPPER)
        wrapper.chmod(0o700)
        # What ssh keeps after a login: each device has a host key of its own.
        with (root / "trust").open("w") as trust:
            for i, (name, (_, host)) in enumerate(PEERS.items(), 1):
                blob = b"\0\0\0\x0bssh-ed25519\0\0\0\x20" + bytes([i]) * 32
                trust.write(f"{name},{host},{name}.local ssh-ed25519 {base64.b64encode(blob).decode()}\n")
        for endpoint in PEERS:
            (root / endpoint / "home/.ssh").mkdir(parents=True)
            (root / endpoint / "home/.ssh/config").write_text("# untouched fixture config\n")
            (root / endpoint / "home/.ssh/known_hosts").write_text("# untouched personal trust\n")
            authorized = root / endpoint / "home/.ssh/authorized_keys"
            authorized.write_bytes(UNRELATED_KEY)  # Deliberately no final newline.
            authorized.chmod(0o600)
            self.state(endpoint).mkdir(parents=True)
            self.state(endpoint).chmod(0o700)
            self.write(endpoint, "devices.json", [device(endpoint, local=True)])
        self.write("ironbridge", "devices.json", [device("ironbridge", local=True),
                                                   device("concerto"), device("thistledown"), device("robot")])
        self.write("ironbridge", "device-policies.json", {"devices": {
            f"{MACHINE}:{PEERS[name][0]}": {"access": "core", "availability": "usually_up"}
            for name in ("concerto", "thistledown")
        }})

    def state(self, endpoint):
        return self.root / endpoint / "state/cx"

    def write(self, endpoint, filename, value):
        (self.state(endpoint) / filename).write_text(json.dumps(value))
        (self.state(endpoint) / filename).chmod(0o600)

    def read(self, endpoint, filename):
        return json.loads((self.state(endpoint) / filename).read_text())

    def env(self, mode="success"):
        return dict(os.environ, HOME=str(self.root / "ironbridge/home"),
                    XDG_STATE_HOME=str(self.root / "ironbridge/state"), USER="tester",
                    PATH=str(self.root / "tools") + os.pathsep + os.environ["PATH"],
                    CX_MESH_FIXTURE=str(self.root), CX_MESH_PEERS=json.dumps(PEERS),
                    CX_MESH_BINARY=BINARY, CX_MESH_ORIGIN="ironbridge", CX_MESH_MODE=mode,
                    CX_MESH_ADDRESSES=json.dumps(self.mesh), CX_MESH_SSH_CONFIG=self.ssh_config,
                    CX_MESH_REAL_SSH=shutil.which("ssh"),
                    CX_TEST_MESH_ADDRESS=self.mesh.get("ironbridge", ""))

    def add(self, *args, mode="success"):
        """`cx add` as typed in a shell on ironbridge; returns what it showed."""
        result = subprocess.run([BINARY, "add", *args], env=self.env(mode), umask=0o022,
                                stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
        assert result.returncode == 0, result.stdout + result.stderr
        return result.stdout + result.stderr

    def key(self, endpoint):
        return " ".join((self.state(endpoint) / "peer-ssh/id_ed25519.pub").read_text().split()[:2])

    def authorized(self, endpoint):
        return (self.root / endpoint / "home/.ssh/authorized_keys").read_text()

    def access(self, name):
        policies = self.read("ironbridge", "device-policies.json")["devices"]
        return policies[f"{MACHINE}:{PEERS[name][0]}"]["access"]

    def at_home(self):
        """The user's SSH config: NAME.local while this file exists, else the mesh name."""
        marker = self.root / "at-home"
        marker.touch()
        config = self.root / "ssh_config"
        hosts = "".join(f"""Match originalhost {name},{name}.mesh.example exec "test -e {marker}"
  HostName {name}.local
Match originalhost {name}
  HostName {name}.mesh.example
Host {name} {name}.mesh.example
  User {account}
""" for name, (account, _) in PEERS.items())
        config.write_text(hosts)
        config.chmod(0o600)
        self.ssh_config = str(config)

    def given(self):
        """The addresses each device was given for the others (never this viewer's own list)."""
        names = {f"{MACHINE}:{account}": name for name, (account, _) in PEERS.items()}
        return {holder: {names[d["id"]]: d["target"] for d in self.read(holder, "devices.json") if d["target"]}
                for holder in ("concerto", "thistledown")}

    def sync(self, mode="success"):
        return subprocess.run([BINARY, "device", "sync"], env=self.env(mode), umask=0o002,
                              capture_output=True, text=True, timeout=120)

    def startup(self):
        """Normal interactive startup must bootstrap without a pairing command."""
        master, slave = pty.openpty()
        environment = self.env()
        environment.update(TERM="xterm-256color", HTTP_PROXY="http://127.0.0.1:9",
                           HTTPS_PROXY="http://127.0.0.1:9", ALL_PROXY="http://127.0.0.1:9",
                           http_proxy="http://127.0.0.1:9", https_proxy="http://127.0.0.1:9",
                           all_proxy="http://127.0.0.1:9", NO_PROXY="", no_proxy="")
        process = subprocess.Popen([BINARY], env=environment, stdin=slave, stdout=slave,
                                   stderr=slave, start_new_session=True, cwd=self.root)
        os.close(slave)
        # One round opens about 20 helpers, and each probes the agents through a login shell.
        # GitHub's runners take over 20 s for what takes 2 s elsewhere. Under 60 s, so a retry can't hide a failed round.
        deadline = time.monotonic() + 55
        complete = False
        try:
            while time.monotonic() < deadline:
                assert process.poll() is None, "normal CX startup exited before mesh enrollment"
                # Drain terminal output boundedly; never retain session content.
                if select.select([master], [], [], 0.05)[0]:
                    try:
                        os.read(master, 65536)
                    except OSError:
                        pass
                try:
                    self.assert_mesh()
                    complete = True
                    break
                except (AssertionError, FileNotFoundError, json.JSONDecodeError):
                    continue
            if not complete:
                requests = self.root / "requests.jsonl"
                evidence = requests.read_text()[-6000:] if requests.exists() else "no SSH requests"
                errors = self.root / "errors.jsonl"
                if errors.exists():evidence += errors.read_text()[-4000:]
                raise AssertionError("normal CX startup did not enroll six core edges within 55 seconds; " + evidence)
        finally:
            # Stop only the owned UI process and subprocess group.
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=3)
            os.close(master)

    def revoke_during_reverse(self, action):
        """A local user action wins while an authenticated reverse probe waits."""
        peer = device("ironbridge")
        peer["target"] = f"tester@{LOCAL_ADDRESS}"
        self.write("concerto", "devices.json", [device("concerto", local=True), peer])
        self.write("concerto", "device-policies.json", {"devices": {
            peer["id"]: {"access": "core", "availability": "usually_up"}
        }})
        environment = self.env("reverse-barrier")
        environment.update(HOME=str(self.root / "concerto/home"),
                           XDG_STATE_HOME=str(self.root / "concerto/state"),
                           USER="carol", CX_MESH_ORIGIN="concerto")
        request = dict(version=1, id="barrier", op=dict(op="peer_enroll", args=dict(peer=peer, replace_stale=True)))
        payload = json.dumps(request).encode()
        process = subprocess.Popen([BINARY, "helper"], env=environment, stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
        try:
            process.stdin.write(b"CX1 " + str(len(payload)).encode() + b"\n" + payload)
            process.stdin.flush()
            deadline = time.monotonic() + 10
            while not (self.root / "barrier-reached").exists():
                assert process.poll() is None, "helper exited before reverse barrier"
                assert time.monotonic() < deadline, "helper never attempted reverse probe"
                time.sleep(.01)
            command = [BINARY, "device", action, "ironbridge"]
            mutation = subprocess.run(command, env=environment, capture_output=True, timeout=5)
            assert mutation.returncode == 0, mutation.stderr
            expected_devices = (self.state("concerto") / "devices.json").read_bytes()
            expected_policy_path = self.state("concerto") / "device-policies.json"
            expected_policy = expected_policy_path.read_bytes()
            (self.root / "barrier-release").touch()
            process.stdin.close()
            process.stdin = None
            output, errors = process.communicate(timeout=10)
            assert process.returncode == 0, errors
            header, payload = output.split(b"\n", 1)
            assert header == b"CX1 " + str(len(payload)).encode()
            assert json.loads(payload)["error"], "concurrent local revocation was ignored"
            assert (self.state("concerto") / "devices.json").read_bytes() == expected_devices
            assert expected_policy_path.read_bytes() == expected_policy
            if action == "remove":
                assert all(p["id"] != peer["id"] for p in self.read("concerto", "devices.json"))
                # A fresh enrollment also respects the removal tombstone.
                retry = subprocess.run([BINARY, "helper"], env=environment,
                                       input=b"CX1 " + str(len(json.dumps(request).encode())).encode() + b"\n" + json.dumps(request).encode(),
                                       capture_output=True, timeout=5)
                assert retry.returncode == 0, retry.stderr
                assert json.loads(retry.stdout.split(b"\n", 1)[1])["error"]
            else:
                policy = self.read("concerto", "device-policies.json")
                assert policy["devices"][peer["id"]]["access"] == "directed"
        finally:
            (self.root / "barrier-release").touch()
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=3)

    def security_invariants(self):
        for endpoint in PEERS:
            home = self.root / endpoint / "home"
            assert (home / ".ssh/config").read_text() == "# untouched fixture config\n"
            assert (home / ".ssh/known_hosts").read_text() == "# untouched personal trust\n"
            authorized = (home / ".ssh/authorized_keys").read_bytes()
            assert authorized.startswith(UNRELATED_KEY), "existing authorized key changed"
            assert authorized.count(UNRELATED_KEY) == 1, "existing authorized key duplicated"
            if endpoint == "robot":
                assert authorized == UNRELATED_KEY, "Directed device authorization changed"
        requests = (self.root / "requests.jsonl").read_text() if (self.root / "requests.jsonl").exists() else ""
        assert "PRIVATE KEY" not in requests
        connections = (self.root / "connections.jsonl").read_text() if (self.root / "connections.jsonl").exists() else ""
        assert all(json.loads(line)["target"] != "robot" or json.loads(line)["op"] not in
                   ("peer_identity", "peer_configure", "peer_enroll") for line in requests.splitlines())

    def assert_mesh(self):
        for endpoint in ("ironbridge", "concerto", "thistledown"):
            peers = self.read(endpoint, "devices.json")
            expected = {f"{MACHINE}:{PEERS[name][0]}" for name in ("ironbridge", "concerto", "thistledown")
                        if name != endpoint}
            observed = {peer["id"] for peer in peers if peer["target"] and peer["account"] != "robot"}
            assert expected == observed, (endpoint, expected, observed)
            if endpoint != "ironbridge":
                assert all(peer["account"] != "robot" for peer in peers), endpoint

    def private_keys(self):
        found = {}
        for endpoint in ("ironbridge", "concerto", "thistledown"):
            keys = []
            for path in (self.root / endpoint).rglob("*"):
                if path.is_file() and path.stat().st_size <= 16384:
                    value = path.read_bytes()
                    if value.startswith(b"-----BEGIN OPENSSH PRIVATE KEY-----"):
                        assert stat.S_IMODE(path.stat().st_mode) == 0o600, path
                        keys.append((str(path.relative_to(self.root)), value))
            assert keys, (endpoint, "managed private client key missing")
            found[endpoint] = keys
        return found

    def managed_trust(self):
        result = {}
        for endpoint in ("ironbridge", "concerto", "thistledown"):
            for path in (self.state(endpoint) / "peer-ssh/known_hosts",
                         self.state(endpoint) / "peer-ssh/peers.json",
                         self.root / endpoint / "home/.ssh/authorized_keys"):
                result[str(path.relative_to(self.root))] = path.read_bytes()
        return result


for action in ("remove", "demote"):
    with tempfile.TemporaryDirectory(prefix="cx-race-") as temporary:
        fixture = Fixture(pathlib.Path(temporary))
        fixture.revoke_during_reverse(action)
        fixture.security_invariants()

with tempfile.TemporaryDirectory(prefix="cx-ui-") as temporary:
    fixture = Fixture(pathlib.Path(temporary))
    fixture.startup()
    fixture.assert_mesh()
    fixture.security_invariants()

with tempfile.TemporaryDirectory(prefix="cx-rt-") as temporary:
    fixture = Fixture(pathlib.Path(temporary))
    fixture.write("ironbridge", "routes.json", {"concerto": ["fixture-gateway"]})
    previous = (fixture.state("ironbridge") / "routes.json").read_bytes()
    fixture.sync()
    requests = [json.loads(line) for line in (fixture.root / "requests.jsonl").read_text().splitlines()]
    assert not any(r["target"] == "concerto" for r in requests), requests
    assert (fixture.state("ironbridge") / "routes.json").read_bytes() == previous
    assert len(fixture.read("concerto", "devices.json")) == 1
    assert not any(p["id"] == f"{MACHINE}:carol" for p in fixture.read("thistledown", "devices.json"))
    fixture.security_invariants()

with tempfile.TemporaryDirectory(prefix="cx-old-") as temporary:
    fixture = Fixture(pathlib.Path(temporary))
    # Alias meaningful on the viewer was previously persisted on the receiver.
    # It is stale there; automatic setup must adopt the proven portable address.
    fixture.write("concerto", "devices.json", [device("concerto", local=True), device("ironbridge")])
    fixture.write("concerto", "device-policies.json", {"devices": {
        f"{MACHINE}:tester": {"access": "core", "availability": "usually_up"}
    }})
    repaired = fixture.sync("stale-alias")
    assert repaired.returncode == 0, repaired.stderr
    fixture.assert_mesh()
    repaired_peer = next(peer for peer in fixture.read("concerto", "devices.json")
                         if peer["id"] == f"{MACHINE}:tester")
    assert repaired_peer["target"] == f"tester@{LOCAL_ADDRESS}", repaired_peer
    fixture.security_invariants()

with tempfile.TemporaryDirectory(prefix="cx-peer-mesh-") as temporary:
    fixture = Fixture(pathlib.Path(temporary))
    # Start with no managed key, reciprocal enrollment or private host trust.
    offline = fixture.sync("offline")
    assert offline.returncode in (0, 1), offline.stderr
    thistledown = fixture.read("thistledown", "devices.json")
    assert len(thistledown) == 1 and thistledown[0]["target"] is None, thistledown
    concerto = fixture.read("concerto", "devices.json")
    assert any(peer["id"] == f"{MACHINE}:tester" for peer in concerto), offline.stderr
    fixture.security_invariants()

    # An ordinary retry recovers an offline core peer and completes every edge.
    recovered = fixture.sync()
    assert recovered.returncode == 0, recovered.stderr
    fixture.assert_mesh()
    fixture.security_invariants()
    original_keys = fixture.private_keys()
    original_authorizations = {
        endpoint: (fixture.root / endpoint / "home/.ssh/authorized_keys").read_bytes()
        for endpoint in ("ironbridge", "concerto", "thistledown")
    }

    repeated = fixture.sync()
    assert repeated.returncode == 0, repeated.stderr
    fixture.assert_mesh()
    fixture.security_invariants()
    assert fixture.private_keys() == original_keys, "retry rotated a managed client key"
    for endpoint, contents in original_authorizations.items():
        assert (fixture.root / endpoint / "home/.ssh/authorized_keys").read_bytes() == contents, endpoint

    # Stable account/machine identity does not authorize a silent host-key change.
    # Failure remains pending; existing trusted pins and authorizations survive.
    trusted = fixture.managed_trust()
    changed = fixture.sync("changed-host-key")
    assert changed.returncode in (0, 1), changed.stderr
    assert "pending" in (changed.stdout + changed.stderr).lower(), changed.stdout + changed.stderr
    assert fixture.managed_trust() == trusted, "changed host key replaced managed trust"
    assert fixture.private_keys() == original_keys
    fixture.security_invariants()

with tempfile.TemporaryDirectory(prefix="cx-edge-") as temporary:
    fixture = Fixture(pathlib.Path(temporary))
    concerto, thistledown = f"{MACHINE}:carol", f"{MACHINE}:bob"
    # Viewer-local edge policy, one-way as stored: concerto -> thistledown key, reverse none.
    fixture.write("ironbridge", "edges.json", {"version": 1, "edges": [
        {"from": concerto, "to": thistledown, "policy": "key", "updated_at": 1},
        {"from": thistledown, "to": concerto, "policy": "none", "updated_at": 1}]})
    result = fixture.sync()
    assert result.returncode == 0, result.stderr
    output = json.loads(result.stdout)
    pair = next(r for r in output["ready"] if {r["from"], r["to"]} == {"concerto", "thistledown"})
    assert pair["bidirectional"] is False and pair["forward"] != pair["reverse"], pair
    key = lambda endpoint: " ".join((fixture.state(endpoint) / "peer-ssh/id_ed25519.pub").read_text().split()[:2])
    authorized = lambda endpoint: (fixture.root / endpoint / "home/.ssh/authorized_keys").read_text()
    assert key("concerto") in authorized("thistledown"), "one-way forward key missing"
    assert key("thistledown") not in authorized("concerto"), "one-way reverse key installed"
    assert any(p["id"] == thistledown for p in fixture.read("concerto", "devices.json"))
    assert not any(p["id"] == concerto for p in fixture.read("thistledown", "devices.json"))
    # Viewer edges keep their migrated core posture.
    assert key("ironbridge") in authorized("concerto") and key("concerto") in authorized("ironbridge")
    fixture.security_invariants()

# The enrollment script refuses a home below a directory all users share, such as /tmp.
CACHE = pathlib.Path.home() / ".cache"
CACHE.mkdir(exist_ok=True)

with tempfile.TemporaryDirectory(prefix="cx-one-way-", dir=CACHE, ignore_cleanup_errors=True) as temporary:
    fixture = Fixture(pathlib.Path(temporary))
    fixture.write("ironbridge", "devices.json",
                  [d for d in fixture.read("ironbridge", "devices.json") if d["name"] != "robot"])
    robot = f"{MACHINE}:robot"

    def untouched():
        """No key of the robot anywhere, none on it, and only this viewer lists it."""
        assert fixture.access("robot") == "directed"
        assert not (fixture.state("robot") / "peer-ssh").exists(), "the robot was asked for a key"
        for name in ("ironbridge", "concerto", "thistledown"):
            pins = fixture.state(name) / "peer-ssh/peers.json"
            assert not pins.exists() or robot not in pins.read_text(), name
            assert name == "ironbridge" or all(d["id"] != robot for d in fixture.read(name, "devices.json"))
        fixture.security_invariants()

    # Other cx processes sync without a pause while the robot is added, and at no moment do the
    # files they choose from show it as core. (The sync before keeps their rounds short.)
    fixture.sync()
    running = True

    def syncing():
        while running:
            result = fixture.sync()
            assert result.returncode == 0, result.stderr

    def watching():
        while running:
            policies = fixture.read("ironbridge", "device-policies.json")["devices"]
            assert policies.get(robot, {}).get("access") != "core", "the robot was core for a moment"

    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        loops = [pool.submit(syncing), pool.submit(syncing), pool.submit(watching)]
        try:
            shown = fixture.add("--one-way", "robot@robot.example")
            assert fixture.access("robot") == "directed"
            time.sleep(2)
        finally:
            running = False
        for loop in loops:
            loop.result()
    assert "one-way" in shown and "no key" in shown, shown
    result = fixture.sync()
    assert json.loads(result.stdout)["state"] == "ready", result.stdout
    fixture.assert_mesh()
    untouched()
    # Added again without the option it stays one-way, and says so.
    again = fixture.add("robot@robot.example")
    assert "one-way" in again, again
    fixture.sync()
    untouched()

    # What a device says of itself proves nothing: a robot that says it is a core device takes
    # neither its record nor its keys, and an account that is no plain name is not taken at all.
    def kept():
        files = [fixture.state("ironbridge") / f for f in ("devices.json", "device-policies.json")]
        return [f.read_text() for f in files], [fixture.authorized(n) for n in ("ironbridge", "thistledown")]

    before = kept()
    for says, why in ((dict(account="carol"), "SSH host keys"), (dict(account="tester"), "this device itself"),
                      (dict(account="robot\nMatch all\n ProxyCommand touch owned"), "account name"),
                      (dict(host="a b"), "host name"), (dict(machine_id="x\ny"), "machine id")):
        (fixture.root / "says.json").write_text(json.dumps(says))
        for posture in (["--one-way"], []) if "account" in says else ([],):
            refused = subprocess.run([BINARY, "add", *posture, "robot@robot.example"], env=fixture.env(), umask=0o022,
                                     stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
            assert refused.returncode != 0 and why in refused.stderr, (says, refused.stdout, refused.stderr)
            assert kept() == before, (says, "a refused device changed something")
    (fixture.root / "says.json").unlink()
    # The robot itself, at another address: its host key is the one kept for it, and its record moves.
    moved = fixture.add("robot@robot.local")
    assert "one-way" in moved, moved
    listed = [d for d in fixture.read("ironbridge", "devices.json") if d["id"] == robot]
    assert [d["target"] for d in listed] == ["robot@robot.local"], listed
    fixture.sync()
    untouched()

    # A core device added again as one-way loses the keys cx installed for it, here and on the
    # other core devices; keys of others and the user's own lines stay.
    concerto = fixture.key("concerto")
    assert concerto in fixture.authorized("ironbridge") and concerto in fixture.authorized("thistledown")
    shown = fixture.add("--one-way", "concerto")
    assert fixture.access("concerto") == "directed"
    assert "thistledown" in shown and "cx device demote concerto" in shown, shown
    for _ in range(2):
        for name in ("ironbridge", "thistledown"):
            assert concerto not in fixture.authorized(name), (name, "still lets concerto in", shown)
        assert fixture.key("thistledown") in fixture.authorized("ironbridge")
        assert fixture.key("ironbridge") in fixture.authorized("thistledown")
        fixture.sync()
    fixture.security_invariants()

with tempfile.TemporaryDirectory(prefix="cx-pending-", dir=CACHE, ignore_cleanup_errors=True) as temporary:
    fixture = Fixture(pathlib.Path(temporary))
    # What is not connected yet is named with its reason, for a device that does not answer...
    shown = fixture.add("concerto", mode="offline")
    assert "both ways" in shown and "--one-way" in shown, shown
    pending = next(line for line in shown.splitlines() if line.strip().startswith("thistledown:"))
    assert "No route" in pending, shown
    assert "cx device sync" in shown, shown
    # ...and another process at it is no fault.
    with (fixture.state("ironbridge") / "peer-sync.lock").open("a") as held:
        fcntl.flock(held, fcntl.LOCK_EX)
        shown = fixture.add("concerto")
        assert "another cx process" in shown and "pending" not in shown, shown
        busy = json.loads(fixture.sync().stdout)
        assert busy["state"] == "busy" and "another cx process" in busy["reason"], busy
    assert "verified" in fixture.add("concerto")
    fixture.assert_mesh()

with tempfile.TemporaryDirectory(prefix="cx-away-") as temporary:
    fixture = Fixture(pathlib.Path(temporary))
    fixture.at_home()

    def synced(mode="success"):
        result = fixture.sync(mode)
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout)

    # No device is on a mesh: the address at home is all there is, as before.
    assert synced()["state"] == "ready"
    lan = {"concerto": {"ironbridge": f"tester@{LOCAL_ADDRESS}", "thistledown": "bob@thistledown.local"},
           "thistledown": {"ironbridge": f"tester@{LOCAL_ADDRESS}", "concerto": "carol@concerto.local"}}
    assert fixture.given() == lan, fixture.given()
    # Two of them joined one: each gets the other's mesh address in place of the one that core
    # sync wrote; thistledown, on no mesh, keeps and gives what works at home.
    fixture.mesh = {name: MESH[name] for name in ("ironbridge", "concerto")}
    assert synced()["state"] == "ready"
    joined = json.loads(json.dumps(lan))
    joined["concerto"]["ironbridge"] = "tester@100.96.0.1"
    assert fixture.given() == joined, fixture.given()
    fixture.mesh = MESH
    assert synced()["state"] == "ready"
    away = {"concerto": {"ironbridge": "tester@100.96.0.1", "thistledown": "bob@100.96.0.3"},
            "thistledown": {"ironbridge": "tester@100.96.0.1", "concerto": "carol@100.96.0.2"}}
    assert fixture.given() == away, fixture.given()
    # The mesh is down and this viewer knows only its address at home: the stored one stays.
    fixture.mesh = {}
    report = synced("mesh-down")
    assert fixture.given() == away, fixture.given()
    assert any("keeps tester@100.96.0.1" in p["reason"] for p in report["pending"]), report
    fixture.security_invariants()

with tempfile.TemporaryDirectory(prefix="cx-given-") as temporary:
    fixture = Fixture(pathlib.Path(temporary))
    fixture.at_home()
    # The user gave a full name: others get it, not what the SSH config makes of it at home.
    devices = fixture.read("ironbridge", "devices.json")
    next(d for d in devices if d["name"] == "concerto")["target"] = "carol@concerto.mesh.example"
    fixture.write("ironbridge", "devices.json", devices)
    # What cx saw earlier of a device's own addresses counts too.
    fixture.write("ironbridge", "addresses.json", {"thistledown": {"overlay": "100.96.0.3"}})
    fixture.mesh = {"concerto": MESH["concerto"], "thistledown": MESH["thistledown"]}
    result = fixture.sync()
    assert json.loads(result.stdout)["state"] == "ready", result.stdout
    assert fixture.given()["thistledown"]["concerto"] == "carol@concerto.mesh.example", fixture.given()
    assert fixture.given()["concerto"]["thistledown"] == "bob@100.96.0.3", fixture.given()
    fixture.security_invariants()

print(json.dumps(dict(result="PASS", real_helpers=True, one_way_add_beside_running_syncs=True,
                      one_way_takes_core_keys_back=True, impostor_takes_no_record_or_key=True, pending_and_busy_in_words=True,
                      mesh_addresses_exported_at_home=True, stored_mesh_address_kept=True, three_core_devices=True, one_way_core_edge=True,
                      normal_ui_startup_bootstraps=True, stored_gateway_route_not_exported=True,
                      stale_core_alias_adopts_verified_portable_endpoint=True,
                      removal_and_demotion_win_during_reverse_probe=True,
                      offline_then_recovered=True, all_six_edges_registered=True,
                      directed_device_excluded=True, private_key_mode_600=True,
                      no_private_key_transmitted=True, repeated_sync_idempotent=True,
                      changed_host_key_rejected=True,
                      existing_authorized_key_without_newline_preserved=True,
                      personal_ssh_config_and_trust_unchanged=True)))
