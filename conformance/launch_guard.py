#!/usr/bin/env python3
"""Launch guard for brokers and containers started by the test harnesses.

Every broker a harness starts on a host goes through this guard, and so does every compose
project a harness brings up. The rules:

  * A host-launched Antares Core binds an explicit loopback address (127.0.0.0/8 or ::1, literal,
    with an explicit port). A missing bind, a hostname, a wildcard (0.0.0.0, ::) or any other
    address is refused before anything is started; so is a port that is already taken.
  * The broker gets a fresh directory of its own for its data file and log, and an environment
    built from scratch (PATH plus the ANTARES_* settings given here), so an inherited
    ANTARES_BIND or data file cannot leak in.
  * The binary is started with no arguments. It is identified by the SHA-256 of its file and by
    the /health of the instance started here, never by running it with --version or --help
    (it does not parse arguments and would start a listener on the default 127.0.0.1:1026).
  * Startup is verified: /health answers on the requested address, and every TCP socket the
    process listens on is a loopback address. Otherwise the process is stopped and the start
    fails.
  * Cleanup is verified: the recorded PID is checked to be the process started here before it
    is signalled (never pkill), and after it exits the port is checked to be closed. The data
    directory is kept as evidence; nothing is deleted.
  * A compose project's containers publish ports to loopback addresses only, and none uses the
    host network.

Usage (python3 -I conformance/launch_guard.py ...):
  check-bind ADDRESS
  build-id BINARY
  start --binary BIN --bind ADDR --base DIR --name NAME [--store sqlite|memory] [--fsync]
        [--env KEY=VALUE ...] [--expect-commit SHA] [--timeout SECONDS]
        -> prints the path of the state file (JSON) on success
  stop STATE_FILE [--timeout SECONDS]
  check-compose PROJECT
"""

import argparse
import hashlib
import ipaddress
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request

ALLOWED_ENV_PREFIX = "ANTARES_"
MARKER = ".launch-guard"
# Brokers started by this process, so that they can be waited for (reaped) when stopped here.
_CHILDREN = {}


class GuardError(Exception):
    """A rule was not met; nothing was started, or what was started has been stopped."""


def parse_bind(text):
    """Returns (host, port) for an explicit loopback address, or raises GuardError."""
    if not text:
        raise GuardError("no bind address: set an explicit loopback address such as 127.0.0.1:21030")
    if text.startswith("["):
        host, sep, port = text[1:].partition("]:")
        if not sep:
            raise GuardError(f"{text!r} is not [IPv6]:port")
    else:
        host, sep, port = text.rpartition(":")
        if not sep:
            raise GuardError(f"{text!r} has no port")
    try:
        address = ipaddress.ip_address(host)
    except ValueError:
        raise GuardError(f"{host!r} is not a literal IP address (hostnames are refused)") from None
    if not address.is_loopback:
        raise GuardError(f"{host} is not a loopback address")
    if not port.isdigit() or not 1 <= int(port) <= 65535:
        raise GuardError(f"{port!r} is not an explicit port between 1 and 65535")
    return str(address), int(port)


def port_in_use(host, port):
    family = socket.AF_INET6 if ":" in host else socket.AF_INET
    with socket.socket(family, socket.SOCK_STREAM) as s:
        s.settimeout(0.5)
        return s.connect_ex((host, port)) == 0


def build_id(binary):
    digest = hashlib.sha256()
    with open(binary, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _proc_address(hex_addr):
    """An address from /proc/net/tcp or tcp6 ("0100007F:5209")."""
    host, port = hex_addr.split(":")
    raw = bytes.fromhex(host)
    if len(raw) == 4:
        ip = ipaddress.IPv4Address(raw[::-1])
    else:
        words = [raw[i:i + 4][::-1] for i in range(0, 16, 4)]
        ip = ipaddress.IPv6Address(b"".join(words))
        if ip.ipv4_mapped:
            ip = ip.ipv4_mapped
    return ip, int(port, 16)


def listeners_from_proc(tcp_tables, inodes):
    """Listening (address, port) pairs of the given socket inodes, from /proc/net/tcp* text."""
    out = []
    for table in tcp_tables:
        for line in table.splitlines()[1:]:
            fields = line.split()
            if len(fields) > 9 and fields[3] == "0A" and fields[9] in inodes:
                out.append(_proc_address(fields[1]))
    return out


def listeners_from_lsof(text):
    """Listening (address, port) pairs from `lsof -nP -a -p PID -iTCP -sTCP:LISTEN -Fn`."""
    out = []
    for line in text.splitlines():
        if not line.startswith("n"):
            continue
        host, _, port = line[1:].rpartition(":")
        host = host.strip("[]")
        ip = ipaddress.ip_address("0.0.0.0") if host == "*" else ipaddress.ip_address(host)
        out.append((ip, int(port)))
    return out


def listeners(pid):
    if os.path.isdir(f"/proc/{pid}/fd"):
        inodes = set()
        for fd in os.listdir(f"/proc/{pid}/fd"):
            try:
                link = os.readlink(f"/proc/{pid}/fd/{fd}")
            except OSError:
                continue
            if link.startswith("socket:["):
                inodes.add(link[8:-1])
        tables = []
        for name in ("/proc/net/tcp", "/proc/net/tcp6"):
            if os.path.exists(name):
                with open(name) as f:
                    tables.append(f.read())
        return listeners_from_proc(tables, inodes)
    result = subprocess.run(["lsof", "-nP", "-a", "-p", str(pid), "-iTCP", "-sTCP:LISTEN", "-Fn"],
                            capture_output=True, text=True, check=False)
    return listeners_from_lsof(result.stdout)


def check_listeners(found, port):
    """Every listener is loopback, and the requested port is among them."""
    if not found:
        raise GuardError("the process listens on nothing")
    exposed = [f"{ip}:{p}" for ip, p in found if not ip.is_loopback]
    if exposed:
        raise GuardError(f"the process listens on non-loopback addresses: {', '.join(exposed)}")
    if port not in {p for _, p in found}:
        raise GuardError(f"the process does not listen on port {port}")


def health(host, port, timeout=2.0):
    url = f"http://[{host}]:{port}/health" if ":" in host else f"http://{host}:{port}/health"
    with urllib.request.urlopen(url, timeout=timeout) as r:
        return json.loads(r.read())


def _is_ours(state):
    """Whether the recorded PID is still the process this guard started."""
    pid = state["pid"]
    if os.path.isdir(f"/proc/{pid}"):
        try:
            exe = os.path.realpath(f"/proc/{pid}/exe")
            with open(f"/proc/{pid}/cmdline", "rb") as f:
                argv = f.read().decode(errors="replace").split("\0")
            with open(f"/proc/{pid}/environ", "rb") as f:
                env = f.read().split(b"\0")
        except OSError:
            return False
        bind = f"ANTARES_BIND={state['bind']}".encode()
        # The executable is the binary (or, for a script, its command line names it), and the
        # environment carries the bind this guard set.
        named = exe.removesuffix(" (deleted)") == state["binary"] or state["binary"] in argv
        return named and bind in env
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    # Without /proc (macOS): the binary must be one of the words of the process's command line.
    result = subprocess.run(["ps", "-o", "command=", "-p", str(pid)], capture_output=True, text=True)
    return state["binary"] in result.stdout.split()


def _alive(pid):
    child = _CHILDREN.get(pid)
    if child is not None:
        return child.poll() is None
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    try:
        with open(f"/proc/{pid}/stat") as f:
            return f.read().split(")")[-1].split()[0] != "Z"
    except OSError:
        return True


def _terminate(pid, timeout):
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline and _alive(pid):
        time.sleep(0.1)
    if _alive(pid):
        os.kill(pid, signal.SIGKILL)
        time.sleep(0.5)


def start(binary, bind, base, name, store="sqlite", fsync=False, extra_env=(), expect_commit=None, timeout=30.0):
    host, port = parse_bind(bind)
    binary = os.path.realpath(binary)
    if not os.access(binary, os.X_OK):
        raise GuardError(f"{binary} is not an executable file")
    if port_in_use(host, port):
        raise GuardError(f"{host}:{port} is already in use; pick a free port for an isolated broker")
    env = {"PATH": "/usr/local/bin:/usr/bin:/bin", "ANTARES_BIND": bind, "ANTARES_STORE": store}
    for item in extra_env:
        key, sep, value = item.partition("=")
        if not sep or not key.startswith(ALLOWED_ENV_PREFIX) and key != "RUST_LOG":
            raise GuardError(f"{item!r}: only ANTARES_* and RUST_LOG settings may be given")
        if key in ("ANTARES_BIND", "ANTARES_DATA_FILE", "ANTARES_STORE"):
            raise GuardError(f"{key} is set by the guard")
        env[key] = value
    os.makedirs(base, exist_ok=True)
    workdir = tempfile.mkdtemp(prefix=f"{name}-", dir=base)
    with open(os.path.join(workdir, MARKER), "w") as f:
        f.write("created by conformance/launch_guard.py\n")
    if store == "sqlite":
        env["ANTARES_DATA_FILE"] = os.path.join(workdir, "data.db")
    env["ANTARES_FSYNC"] = "true" if fsync else env.get("ANTARES_FSYNC", "false")
    state = {"name": name, "binary": binary, "argv0": binary, "sha256": build_id(binary), "bind": bind,
             "workdir": workdir, "env": {k: v for k, v in env.items() if k != "PATH"},
             "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}
    log = open(os.path.join(workdir, "broker.log"), "wb")
    # No arguments: the broker is configured by its environment only.
    proc = subprocess.Popen([binary], env=env, stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
                            cwd=workdir, start_new_session=True)
    state["pid"] = proc.pid
    _CHILDREN[proc.pid] = proc
    try:
        deadline = time.monotonic() + timeout
        answer = None
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                raise GuardError(f"the broker exited with status {proc.returncode} (see {workdir}/broker.log)")
            try:
                answer = health(host, port)
                break
            except OSError:
                time.sleep(0.2)
        if answer is None:
            raise GuardError(f"no /health on {bind} within {timeout} s")
        if expect_commit and answer.get("commit") != expect_commit:
            raise GuardError(f"/health reports commit {answer.get('commit')!r}, expected {expect_commit!r}")
        found = listeners(proc.pid)
        check_listeners(found, port)
    except BaseException:
        _terminate(proc.pid, 5.0)
        raise
    state["health"] = answer
    state["listeners"] = [f"{ip}:{p}" for ip, p in found]
    path = os.path.join(workdir, "broker.json")
    with open(path, "w") as f:
        json.dump(state, f, indent=1, sort_keys=True)
    return path


def stop(state_path, timeout=15.0):
    with open(state_path) as f:
        state = json.load(f)
    host, port = parse_bind(state["bind"])
    pid = state["pid"]
    if _alive(pid):
        if not _is_ours(state):
            raise GuardError(f"PID {pid} is no longer the broker this guard started; not signalling it")
        _terminate(pid, timeout)
    if _alive(pid):
        raise GuardError(f"PID {pid} is still running")
    deadline = time.monotonic() + 5
    while port_in_use(host, port) and time.monotonic() < deadline:
        time.sleep(0.2)
    if port_in_use(host, port):
        raise GuardError(f"{host}:{port} still accepts connections after PID {pid} exited")
    state["stopped"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    state["port_closed"] = True
    with open(state_path, "w") as f:
        json.dump(state, f, indent=1, sort_keys=True)
    return state


def compose_violations(containers):
    """Rule violations in `docker inspect` output for a compose project's containers."""
    problems = []
    for c in containers:
        name = c.get("Name", "?").lstrip("/")
        mode = c.get("HostConfig", {}).get("NetworkMode", "")
        if mode == "host":
            problems.append(f"{name} uses the host network")
        bindings = c.get("HostConfig", {}).get("PortBindings") or {}
        for container_port, hosts in bindings.items():
            for h in hosts or []:
                ip = h.get("HostIp", "")
                try:
                    ok = bool(ip) and ipaddress.ip_address(ip).is_loopback
                except ValueError:
                    ok = False
                if not ok:
                    problems.append(f"{name} publishes {container_port} on {ip or 'all addresses'}")
    return problems


def check_compose(project):
    ids = subprocess.run(["docker", "ps", "-q", "--filter", f"label=com.docker.compose.project={project}"],
                         capture_output=True, text=True, check=True).stdout.split()
    if not ids:
        raise GuardError(f"compose project {project} has no running containers")
    inspected = json.loads(subprocess.run(["docker", "inspect", *ids], capture_output=True, text=True,
                                          check=True).stdout)
    problems = compose_violations(inspected)
    if problems:
        raise GuardError("; ".join(problems))
    return [c["Name"].lstrip("/") for c in inspected]


def main(argv):
    ap = argparse.ArgumentParser(prog="launch_guard.py")
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("check-bind").add_argument("address", nargs="?", default="")
    sub.add_parser("build-id").add_argument("binary")
    s = sub.add_parser("start")
    s.add_argument("--binary", required=True)
    s.add_argument("--bind", default="")
    s.add_argument("--base", required=True)
    s.add_argument("--name", required=True)
    s.add_argument("--store", choices=["sqlite", "memory"], default="sqlite")
    s.add_argument("--fsync", action="store_true")
    s.add_argument("--env", action="append", default=[])
    s.add_argument("--expect-commit")
    s.add_argument("--timeout", type=float, default=30.0)
    t = sub.add_parser("stop")
    t.add_argument("state")
    t.add_argument("--timeout", type=float, default=15.0)
    sub.add_parser("check-compose").add_argument("project")
    args = ap.parse_args(argv)
    try:
        if args.cmd == "check-bind":
            print("%s:%d" % parse_bind(args.address))
        elif args.cmd == "build-id":
            print(build_id(args.binary))
        elif args.cmd == "start":
            print(start(args.binary, args.bind, args.base, args.name, args.store, args.fsync, args.env,
                        args.expect_commit, args.timeout))
        elif args.cmd == "stop":
            state = stop(args.state, args.timeout)
            print(f"stopped PID {state['pid']}; {state['bind']} closed")
        elif args.cmd == "check-compose":
            print(" ".join(check_compose(args.project)))
    except GuardError as e:
        print(f"launch guard: {e}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
