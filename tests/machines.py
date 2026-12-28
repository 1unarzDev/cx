"""Machines for fixtures that need real sshd on several hosts: each is a network, mount and host
name namespace of its own on this one, with its own home (over the account's), sshd on port 22
and `cx`. Nothing here reaches the real network, home, SSH files or cx state.

    enter()                       # first: the script again, in namespaces of its own
    a, b = Machine(root, "a"), Machine(root, "b")
    wire(a, "eth0", ["10.0.0.1/24"], b, "eth0", ["10.0.0.2/24"])
"""
import fcntl
import hashlib
import json
import os
import pathlib
import pwd
import shutil
import signal
import subprocess
import sys
import time

_ENTRY = None if os.environ.get("CX_MACHINES_INSIDE") else pwd.getpwuid(os.getuid())
ACCOUNT = os.environ.get("CX_MACHINES_USER") or _ENTRY.pw_name
HOME = os.environ.get("CX_MACHINES_HOME") or _ENTRY.pw_dir
UID, GID = (os.environ.get("CX_MACHINES_IDS") or f"{os.getuid()} {os.getgid()}").split()
SSHD = shutil.which("sshd") or "/usr/sbin/sshd"
MARKER = "cx-machines-fixture"
BINARY = str(pathlib.Path(sys.argv[1]).resolve())


def enter():
    if _ENTRY is None:
        return
    os.environ.update(CX_MACHINES_INSIDE="1", CX_MACHINES_USER=ACCOUNT, CX_MACHINES_HOME=HOME,
                      CX_MACHINES_IDS=f"{UID} {GID}")
    os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--mount", "--net", "--uts", "--pid", "--cgroup",
                          "--fork", "--kill-child", "--mount-proc", sys.executable, *sys.argv])


def identity(name):
    """What cx knows a machine by."""
    return f"{hashlib.md5(name.encode()).hexdigest()}:{ACCOUNT}"


def sh(*args, **kw):
    r = subprocess.run(args, capture_output=True, text=True, timeout=30, **kw)
    assert r.returncode == 0, (args, r.stdout, r.stderr)
    return r.stdout


# In the machine's namespaces, as their root: its home over the account's, and what is private to it.
SETUP = r'''set -e
mount --make-rprivate /
: > "$1/.local/bin/cx"
mount --bind "$5" "$1/.local/bin/cx"
mount --rbind "$1" "$2"
[ -e "$2/$3" ]
mount --bind "$1/.etc/ssh_config" /etc/ssh/ssh_config
[ -d /etc/ssh/ssh_config.d ] && mount -t tmpfs tmpfs /etc/ssh/ssh_config.d || true
mount --bind "$1/.etc/machine-id" /etc/machine-id
mount --bind "$1/.etc/resolv.conf" /etc/resolv.conf
mount -t tmpfs tmpfs /run
mount -t tmpfs -o mode=1777 tmpfs /dev/shm; : > /dev/shm/cx-isolated
python3 -c 'import socket,sys;socket.sethostname(sys.argv[1])' "$4"
echo "0 0" > /proc/sys/net/ipv4/ping_group_range
echo 0 > /proc/sys/net/ipv4/ip_unprivileged_port_start
ip link set lo up
echo ready
exec sleep infinity
'''


class Machine:
    def __init__(self, root, name, host_key="ed25519"):
        assert not str(root).startswith(HOME + "/"), "the homes cover the account's: set TMPDIR outside it"
        self.name = name
        self.home = root / name
        for sub in (".ssh", ".local/bin", ".local/state/cx", ".etc", "tmp"):
            (self.home / sub).mkdir(parents=True, mode=0o700)
        self.home.chmod(0o700)
        (self.home / MARKER).touch()
        (self.home / ".etc/ssh_config").touch()
        (self.home / ".etc/resolv.conf").touch()
        (self.home / ".etc/machine-id").write_text(identity(name).split(":")[0] + "\n")
        self.new_host_key(host_key)
        sh("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", f"{name}-user", "-f", str(self.home / ".ssh/id_ed25519"))
        self.user_key = (self.home / ".ssh/id_ed25519.pub").read_text()
        self.init = subprocess.Popen(
            ["unshare", "--mount", "--net", "--uts", "sh", "-c", SETUP, "sh", str(self.home), HOME, MARKER, name,
             BINARY],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        said = self.init.stdout.readline()
        assert said == "ready\n", (name, said, self.init.stdout.read())
        self.pid = str(self.init.pid)
        self.sshd = None

    def new_host_key(self, kind="ed25519"):
        """Its sshd shows this one from its next start (`serve`)."""
        for old in (self.home / ".etc").glob("host*"):
            old.unlink()
        sh("ssh-keygen", "-q", "-t", kind, "-N", "", "-C", f"{self.name}-host", "-f", str(self.home / ".etc/host"))
        self.host_key = " ".join((self.home / ".etc/host.pub").read_text().split()[:2])
        (self.home / ".etc/sshd.log").unlink(missing_ok=True)

    def ip(self, *args, check=True):
        r = subprocess.run(["nsenter", "-t", self.pid, "-n", "ip", *args], capture_output=True, text=True, timeout=10)
        assert not check or r.returncode == 0, (self.name, args, r.stderr)
        return r.stdout

    def pings(self, answered):
        sh("nsenter", "-t", self.pid, "-n", "sh", "-c",
           f"echo {int(not answered)} > /proc/sys/net/ipv4/icmp_echo_ignore_all")

    def command(self, args):
        """As the account, in its home. (Never without the home really being the fixture's.)"""
        return ["nsenter", "-t", self.pid, "-m", "-n", "-u", f"--wdns={HOME}", "unshare", "--user",
                f"--map-user={UID}", f"--map-group={GID}", "--", "env", "-i", f"HOME={HOME}", f"USER={ACCOUNT}",
                f"PATH={HOME}/tools:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin", "LANG=C.UTF-8", "SHELL=/bin/sh",
                f"TMPDIR={HOME}/tmp", "sh", "-c", f'[ -e "$HOME/{MARKER}" ] || exit 99; exec "$@"', "sh", *args]

    def run(self, *args, timeout=40, code=0, stdin=""):
        started = time.monotonic()
        r = subprocess.run(self.command(args), input=stdin, capture_output=True, text=True, timeout=timeout)
        self.took = time.monotonic() - started
        assert code is None or r.returncode == code, (self.name, args, r.returncode, r.stdout, r.stderr, self.log())
        return r

    def cx(self, *args, **kw):
        return self.run(f"{HOME}/.local/bin/cx", *args, **kw)

    def log(self):
        log = self.home / ".etc/sshd.log"
        return log.read_text() if log.exists() else ""

    def serve(self, port=22, more=""):
        (self.home / ".etc/sshd.conf").write_text(f"""Port {port}
HostKey {HOME}/.etc/host
PidFile none
AuthorizedKeysFile .ssh/authorized_keys
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
LogLevel VERBOSE
Subsystem sftp internal-sftp
{more}""")
        self.sshd = subprocess.Popen(self.command([SSHD, "-D", "-e", "-f", f"{HOME}/.etc/sshd.conf"]),
                                     stdout=(self.home / ".etc/sshd.log").open("ab"), stderr=subprocess.STDOUT)
        for _ in range(200):
            if "Server listening on" in self.log():
                return
            assert self.sshd.poll() is None, self.log()
            time.sleep(.02)
        raise AssertionError(self.log())

    def lets_in(self, *lines):
        with (self.home / ".ssh/authorized_keys").open("a") as f:
            f.writelines(line.strip() + "\n" for line in lines)
        (self.home / ".ssh/authorized_keys").chmod(0o600)

    def state(self, name, value=None):
        path = self.home / ".local/state/cx" / name
        if value is None:
            return json.loads(path.read_text())
        whole = path.with_name(name + ".fixture")
        whole.write_text(json.dumps(value))
        whole.chmod(0o600)
        whole.rename(path)

    def knows(self, core, **others):
        """The devices on its list, by name with their target, and whom it takes for core."""
        listed = [dict(id="local", name=self.name, target=None, account=ACCOUNT, host=self.name,
                       status="local", observed_at=0)]
        listed += [dict(id=identity(n), name=n, target=t, account=ACCOUNT, host=n, status="unknown", observed_at=0)
                   for n, t in others.items()]
        self.state("devices.json", listed)
        self.state("device-policies.json", {"devices": {identity(n): dict(
            access="core" if n in core else "directed", availability="usually_up") for n in others}})

    def stop(self):
        for process in (self.sshd, self.init):
            if process:
                process.send_signal(signal.SIGKILL)
                process.wait(timeout=5)

    def forget_ways(self):
        """What was found a moment ago is not used again (it holds for seconds)."""
        path = self.home / ".local/state/cx/addresses.json"
        # (With cx's own lock: what a login showed is written after the ssh that asked is over.)
        with path.with_name("addresses.lock").open("a") as lock:
            path.with_name("addresses.lock").chmod(0o600)
            fcntl.flock(lock, fcntl.LOCK_EX)
            book = json.loads(path.read_text()) if path.exists() else {}
            for known in book.values():
                known.pop("jump_at", None)
            if book:
                self.state("addresses.json", book)

    def way(self, name):
        """What plain ssh makes of a name now: (host name, proxy command or None)."""
        self.forget_ways()
        said = dict(line.split(" ", 1) for line in self.run("ssh", "-G", name).stdout.splitlines() if " " in line)
        proxy = said.get("proxycommand")
        return said["hostname"], None if proxy in (None, "none") else proxy


def wire(a, dev_a, addresses_a, b, dev_b, addresses_b):
    a.ip("link", "add", dev_a, "type", "veth", "peer", "name", dev_b, "netns", b.pid)
    for m, dev, addresses in ((a, dev_a, addresses_a), (b, dev_b, addresses_b)):
        for address in addresses:
            m.ip("address", "add", address, "dev", dev, *(["nodad"] if ":" in address else []))
        m.ip("link", "set", dev, "up")


def children(pid):
    """The names of the processes below one."""
    names, left = [], [str(pid)]
    while left:
        for task in pathlib.Path("/proc", left.pop(), "task").glob("*/children"):
            for child in task.read_text().split():
                names.append(pathlib.Path("/proc", child, "comm").read_text().strip())
                left.append(child)
    return names
