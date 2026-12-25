#!/usr/bin/env python3
"""Drive the relay through each proxy it ships a configuration for, and check it.

`deploy/caddy/Caddyfile` and `deploy/nginx/sunrise.conf.template` each claim a
list of properties in their header. This is what makes those claims tested
rather than hoped: for each proxy it starts a fresh `sunrise-server` on its
default loopback bind, starts the proxy's official image beside it with the
shipped file mounted unchanged, and drives it from client containers on a
bridge network, each with its own address:

- the per-address limit trips at the configured threshold for two clients
  independently, and a forged `X-Forwarded-For` or `Forwarded` moves neither;
- the relay logs each refusal under the real client's network, not the
  proxy's;
- the sync event stream arrives unbuffered, and survives longer than the
  relay's 15 s keep-alive interval;
- a body over the limit is refused by the proxy with the relay's own 413 (a
  Gateway has no such limit, so there the relay's own refusal arrives through
  it);
- `/metrics` is unreachable from outside, while the relay serves it on
  loopback;
- readiness (`/ready`, and the `?deep=1` it used to be) is unreachable from
  outside, while the operator listener answers it on loopback.

The relay, the proxy and this script's own checks share a network namespace
made for the test, not the machine's. The shipped files bind 443 on every
address, which fails while anything holds 443 on any one address, and some of
GitHub's hosted runners keep an egress proxy on 127.0.0.2:443
(actions/runner-images#15496).

With `--server` it needs Linux, Docker, a built `sunrise-server`, and `sudo`
that asks for no password: it is used to enter that namespace, and there to run
`ss`, which names the process holding a port only to root. CI runs it as the
`deploy-test` job:

    cargo build -p sunrise-server --bin sunrise-server
    python3 deploy/test/run.py --server target/debug/sunrise-server

The `helm-kind` job runs the same checks through a Gateway, in front of the
chart installed on kind. The relay and the Gateway are up already, and the
clients join kind's Docker network, outside the cluster:

    python3 deploy/test/run.py --gateway 10.78.0.2:31443 \\
        --namespace sunrise --domain sunrise.ci.invalid --network kind

Exit 0 when every check passes for every proxy, 1 when one fails (the relay's
log and the proxy's are printed), 2 when the test cannot run.
"""

from __future__ import annotations

import argparse
import getpass
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
NETWORK = "sunrise-deploy-test"
SUBNET = "10.77.0.0/16"
# The machine's own address on the bridge.
BRIDGE = "10.77.0.2"
# The test namespace's address on the bridge: where the client containers reach
# the proxy.
GATEWAY = "10.77.0.1"
# The relay itself, bypassing whatever is in front of it: its own listeners, or
# port-forwards to them.
UPSTREAM = "127.0.0.1:8443"
OPERATOR = "127.0.0.1:9464"
# One /24 each, below the client network's /16.
CLIENTS = {"a": "1.10", "b": "2.10", "c": "3.10"}
IMAGES = {
    "caddy": "caddy:2.8.4",
    "nginx": "nginx:1.27.3",
    "curl": "curlimages/curl:8.10.1",
}
# `[limits] meta_per_min` in deploy/test/sunrise.toml.
META_LIMIT = 5
# Bits 32-35, `REQUIRED_CLIENT_BITS` in sunrise-wire-protocol: the capabilities
# a session must offer. Protocol constants, so stable across releases.
REQUIRED_CLIENT_BITS = 0xF << 32
OVERSIZE = 3 * 1024 * 1024


class Failure(Exception):
    """A check did not hold."""


def expect(cond: bool, message: str) -> None:
    if not cond:
        raise Failure(message)


def run(*args: str, check: bool = True, timeout: float = 120) -> subprocess.CompletedProcess:
    return subprocess.run(args, check=check, capture_output=True, text=True, timeout=timeout)


def docker(*args: str, check: bool = True, timeout: float = 300) -> subprocess.CompletedProcess:
    return run("docker", *args, check=check, timeout=timeout)


class Response:
    def __init__(self, status: int, headers: dict[str, str], body: str) -> None:
        self.status = status
        self.headers = headers
        self.body = body

    def json(self) -> dict:
        try:
            return json.loads(self.body)
        except json.JSONDecodeError as e:
            raise Failure(f"expected JSON, got {self.body[:200]!r}") from e

    def __repr__(self) -> str:
        return f"<{self.status} {self.headers.get('content-type', '')} {self.body[:120]!r}>"


def parse_include(raw: str) -> Response:
    """Parse `curl -i` output, skipping any interim 1xx head."""
    rest = raw
    while True:
        head, sep, body = rest.partition("\r\n\r\n")
        if not sep:
            head, sep, body = rest.partition("\n\n")
        lines = head.splitlines()
        if not lines or not lines[0].startswith("HTTP/"):
            return Response(0, {}, raw)
        status = int(lines[0].split()[1])
        if 100 <= status < 200 and body.startswith("HTTP/"):
            rest = body
            continue
        headers = {}
        for line in lines[1:]:
            name, _, value = line.partition(":")
            headers[name.strip().lower()] = value.strip()
        return Response(status, headers, body)


class Target:
    """Where the clients reach the relay: a proxy's public listener."""

    def __init__(self, domain: str, address: str, port: int) -> None:
        self.domain = domain
        self.address = address
        self.port = port

    def url(self, path: str) -> str:
        port = "" if self.port == 443 else f":{self.port}"
        return f"https://{self.domain}{port}{path}"


class Client:
    """A container on a Docker network with its own address."""

    def __init__(self, name: str, address: str, network: str, target: Target) -> None:
        self.name = f"sunrise-deploy-client-{name}"
        self.address = address
        self.network = network
        self.target = target

    @property
    def net(self) -> str:
        """This client's network as the relay logs it, its /24."""
        return self.address.rsplit(".", 1)[0] + ".0/24"

    def start(self) -> None:
        docker("rm", "-f", self.name, check=False)
        docker(
            "run", "-d", "--name", self.name, "--network", self.network, "--ip", self.address,
            "--entrypoint", "sleep", IMAGES["curl"], "infinity",
        )

    def stop(self) -> None:
        docker("rm", "-f", self.name, check=False)

    def sh(self, script: str) -> subprocess.CompletedProcess:
        return docker("exec", self.name, "sh", "-c", script, check=False)

    def curl(
        self,
        path: str,
        *,
        method: str = "GET",
        headers: dict[str, str] | None = None,
        data: str | None = None,
        data_file: str | None = None,
        max_time: float = 10,
        stream: bool = False,
        url: str | None = None,
    ) -> tuple[int, Response]:
        """One request through the proxy; the curl exit code and the response."""
        args = [
            "exec", self.name, "curl", "-sk", "-i", "--max-time", str(max_time),
            "--resolve", f"{self.target.domain}:{self.target.port}:{self.target.address}", "-X", method,
        ]
        if stream:
            args.append("-N")
        for name, value in (headers or {}).items():
            args += ["-H", f"{name}: {value}"]
        if data is not None:
            args += ["--data-binary", data]
        if data_file is not None:
            args += ["--data-binary", f"@{data_file}"]
        args.append(url or self.target.url(path))
        done = docker(*args, check=False, timeout=max_time + 30)
        return done.returncode, parse_include(done.stdout)


class Namespace:
    """The network namespace the relay and the proxy share, held by a container."""

    name = "sunrise-deploy-namespace"

    def start(self) -> None:
        docker("rm", "-f", self.name, check=False)
        docker(
            "run", "-d", "--name", self.name, "--network", NETWORK, "--ip", GATEWAY,
            "--entrypoint", "sleep", IMAGES["curl"], "infinity",
        )

    def stop(self) -> None:
        docker("rm", "-f", self.name, check=False)

    def run_self(self) -> int:
        """Run this script again inside the namespace, as the same user."""
        pid = docker("inspect", "-f", "{{.State.Pid}}", self.name).stdout.strip()
        return subprocess.run(
            [
                "sudo", "nsenter", f"--net=/proc/{pid}/ns/net", "sudo", "-u", getpass.getuser(),
                sys.executable, str(pathlib.Path(__file__).resolve()), *sys.argv[1:], "--inside",
            ],
            check=False,
        ).returncode


def port_holders() -> str:
    """What listens on the proxies' ports here: address, process and PID."""
    # Root, because `ss` names only the caller's own processes otherwise.
    return run("sudo", "-n", "ss", "-Hlntup", "( sport = :80 or sport = :443 )").stdout.strip()


class Relay:
    """`sunrise-server` on its default loopback bind, logging to a file."""

    def __init__(self, binary: pathlib.Path, workdir: pathlib.Path) -> None:
        self.binary = binary
        self.workdir = workdir
        self.log_path = workdir / "relay.log"
        self.proc: subprocess.Popen | None = None

    def start(self) -> None:
        data = self.workdir / "data"
        data.mkdir()
        template = (ROOT / "deploy/test/sunrise.toml").read_text()
        config = self.workdir / "sunrise.toml"
        config.write_text(template.replace("@DATA_DIR@", str(data)))
        log = self.log_path.open("w")
        self.proc = subprocess.Popen(
            [str(self.binary), "--config", str(config)],
            stdout=log,
            stderr=subprocess.STDOUT,
            env={"SUNRISE_LOG": "info", "PATH": "/usr/bin:/bin"},
        )
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise Failure(f"the relay exited with {self.proc.returncode}")
            if local("/api/v1/health")[0] == 200:
                return
            time.sleep(0.2)
        raise Failure("the relay did not answer /api/v1/health within 30 s")

    def stop(self) -> None:
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=30)
            except subprocess.TimeoutExpired:
                self.proc.kill()

    def log_text(self) -> str:
        return self.log_path.read_text() if self.log_path.exists() else ""

    def records(self, ev: str) -> list[dict]:
        out = []
        for line in self.log_text().splitlines():
            try:
                record = json.loads(line)
            except json.JSONDecodeError:
                continue
            if record.get("ev") == ev:
                out.append(record)
        return out


class ClusterRelay(Relay):
    """The chart's relay, reached past the Gateway by port-forward."""

    def __init__(self, namespace: str) -> None:
        self.kubectl = ["kubectl", "-n", namespace]
        self.forward: subprocess.Popen | None = None

    def start(self) -> None:
        ports = [f"{at.rsplit(':', 1)[1]}:{at.rsplit(':', 1)[1]}" for at in (UPSTREAM, OPERATOR)]
        self.forward = subprocess.Popen(
            [*self.kubectl, "port-forward", "deployment/sunrise-server", *ports],
            stdout=subprocess.DEVNULL,
        )
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if local("/api/v1/health")[0] == 200:
                return
            time.sleep(0.5)
        raise Failure("the port-forward did not answer /api/v1/health within 30 s")

    def stop(self) -> None:
        if self.forward:
            self.forward.terminate()
            self.forward.wait(timeout=30)

    def log_text(self) -> str:
        return run(*self.kubectl, "logs", "deployment/sunrise-server", "-c", "sunrise-server").stdout


def local(path: str, listener: str = UPSTREAM) -> tuple[int, str]:
    """A GET straight to the relay on loopback, bypassing the proxy."""
    request = urllib.request.Request(f"http://{listener}{path}")
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status, response.read().decode(errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode(errors="replace")
    except OSError:
        return 0, ""


def local_oversize(path: str) -> int:
    """The status the relay itself answers an oversize POST with."""
    request = urllib.request.Request(
        f"http://{UPSTREAM}{path}", data=bytes(OVERSIZE), headers={"Content-Type": "application/json"}
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status
    except urllib.error.HTTPError as e:
        return e.code
    except OSError:
        return 0


def start_proxy(kind: str, workdir: pathlib.Path, domain: str) -> str:
    name = f"sunrise-deploy-{kind}"
    docker("rm", "-f", name, check=False)
    if holders := port_holders():
        raise Failure(f"a port {name} binds is already held:\n{holders}")
    common = ["run", "-d", "--name", name, "--network", f"container:{Namespace.name}"]
    if kind == "caddy":
        docker(
            *common,
            "-e", f"SUNRISE_DOMAIN={domain}",
            "-e", "SUNRISE_TLS=internal",
            "-e", f"SUNRISE_UPSTREAM={UPSTREAM}",
            "-v", f"{ROOT / 'deploy/caddy/Caddyfile'}:/etc/caddy/Caddyfile:ro",
            IMAGES["caddy"],
        )
    else:
        certs = workdir / "certs"
        certs.mkdir()
        run(
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            "-subj", f"/CN={domain}", "-addext", f"subjectAltName=DNS:{domain}",
            "-keyout", str(certs / "privkey.pem"), "-out", str(certs / "fullchain.pem"),
        )
        for pem in certs.iterdir():
            pem.chmod(0o644)
        docker(
            *common,
            "-e", f"SUNRISE_DOMAIN={domain}",
            "-e", f"SUNRISE_UPSTREAM={UPSTREAM}",
            "-e", "SUNRISE_TLS_DIR=/etc/sunrise-tls",
            "-v", f"{ROOT / 'deploy/nginx/sunrise.conf.template'}:/etc/nginx/templates/sunrise.conf.template:ro",
            "-v", f"{certs}:/etc/sunrise-tls:ro",
            IMAGES["nginx"],
        )
    return name


def wait_for_proxy(client: Client, proxy: str | None) -> None:
    deadline = time.monotonic() + 60
    last = None
    while time.monotonic() < deadline:
        _, last = client.curl("/api/v1/health", max_time=5)
        if last.status == 200:
            return
        if proxy and docker("inspect", "-f", "{{.State.Running}}", proxy, check=False).stdout.strip() != "true":
            code = docker("inspect", "-f", "{{.State.ExitCode}}", proxy, check=False).stdout.strip()
            logs = docker("logs", "--tail", "5", proxy, check=False)
            raise Failure(
                f"{proxy} exited with {code} before it answered:\n{logs.stdout}{logs.stderr}"
                f"listening on its ports: {port_holders() or 'nothing'}"
            )
        time.sleep(1)
    raise Failure(f"{proxy or 'the Gateway'} did not proxy /api/v1/health within 60 s: {last!r}")


# --- the checks ---------------------------------------------------------------


def check_limits_per_client(a: Client, b: Client) -> None:
    for client in (a, b):
        for n in range(META_LIMIT):
            _, r = client.curl("/api/v1/meta")
            expect(r.status == 200, f"{client.address}: meta #{n + 1} should pass, got {r!r}")
        _, r = client.curl("/api/v1/meta")
        expect(r.status == 429, f"{client.address}: meta #{META_LIMIT + 1} should be 429, got {r!r}")
        expect(r.json().get("code") == "RATE_LIMITED", f"the 429 must carry RATE_LIMITED: {r!r}")
        retry = r.headers.get("retry-after", "")
        expect(retry.isdigit() and int(retry) >= 1, f"the 429 must carry Retry-After: {r.headers}")
    # A forged hop must not buy a fresh bucket.
    for header in (
        {"X-Forwarded-For": "203.0.113.9"},
        {"Forwarded": "for=203.0.113.9"},
        # Not ASCII: a line the relay could not read would hide the proxy's entry.
        {"X-Forwarded-For": "\u00e9"},
    ):
        _, r = a.curl("/api/v1/meta", headers=header)
        expect(r.status == 429, f"a forged {header} moved the client to another bucket: {r!r}")


def check_logged_by_client_network(relay: Relay, *clients: Client) -> None:
    wanted = {client.net for client in clients}
    seen: set[str] = set()
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        seen = {r.get("client_net", "") for r in relay.records("srv.ratelimit.rejected")}
        if wanted <= seen:
            break
        time.sleep(0.5)
    expect(wanted <= seen, f"refusals must be logged by the client's network; saw {sorted(seen)}")
    expect(seen == wanted, f"a refusal was logged under an address no client has: {sorted(seen)}")
    text = relay.log_text()
    for client in clients:
        expect(client.address not in text, f"the full client address {client.address} reached the log")


def check_event_stream(c: Client) -> None:
    _, meta = c.curl("/api/v1/meta")
    meta = meta.json()
    hello = {
        "client_app_v": "0.0.0-deploy-test",
        "client_platform": "deploy-test",
        "wire_proto_supported": meta["wire_proto_supported"],
        "doc_schema_min": meta["doc_schema_floor"],
        "doc_schema_max": meta["doc_schema_floor"] + 1000,
        "crypto_suite_supported": meta["crypto_suite_supported"],
        "capabilities": REQUIRED_CLIENT_BITS,
        "trace": "01J000000000000000000000000",
    }
    auth = {"Authorization": "Bearer deploy-test", "Content-Type": "application/json"}
    _, r = c.curl("/api/v1/sync/session", method="POST", headers=auth, data=json.dumps(hello))
    expect(r.status == 201, f"a sync session should open through the proxy: {r!r}")
    session = r.json()["session_id"]
    headers = {**auth, "X-Sunrise-Session": session}
    subscribe = {"streams": [{"stream_id": "11" * 16, "cursors": []}]}
    _, r = c.curl("/api/v1/sync/subscribe", method="POST", headers=headers, data=json.dumps(subscribe))
    expect(r.status == 204, f"subscribe should pass through the proxy: {r!r}")

    # Longer than the 15 s keep-alive, so a proxy timeout shorter than it would
    # cut the stream before the comment arrives.
    started = time.monotonic()
    code, r = c.curl(
        "/api/v1/sync/events",
        headers={"Authorization": "Bearer deploy-test", "X-Sunrise-Session": session},
        max_time=20,
        stream=True,
    )
    elapsed = time.monotonic() - started
    expect(r.status == 200, f"the event stream should open: {r!r}")
    expect("text/event-stream" in r.headers.get("content-type", ""), f"not an event stream: {r.headers}")
    # A buffering proxy holds a ~100-byte stream in its buffer until the
    # client gives up, and the client then sees nothing at all.
    expect("caught_up" in r.body, f"the first event never arrived, so the stream was buffered: {r.body!r}")
    expect(
        any(line.startswith(":") and "sunrise" in line for line in r.body.splitlines()),
        f"no keep-alive comment arrived in 20 s; the stream was cut or buffered: {r.body!r}",
    )
    expect(code == 28 and elapsed >= 19, f"the stream ended early (curl {code} after {elapsed:.1f} s)")


def check_oversize_body(c: Client, at_proxy: bool) -> None:
    c.sh(f"head -c {OVERSIZE} /dev/zero > /tmp/oversize")
    _, r = c.curl(
        "/api/v1/devices",
        method="POST",
        headers={"Authorization": "Bearer deploy-test", "Content-Type": "application/json"},
        data_file="/tmp/oversize",
        max_time=30,
    )
    status = local_oversize("/api/v1/devices")
    expect(status == 413, f"the relay itself should refuse the body with 413, got {status}")
    expect(r.status == status, f"the proxy should refuse with the relay's {status}, got {r!r}")
    from_relay = "problem+json" in r.headers.get("content-type", "")
    if at_proxy:
        expect(not from_relay, f"the 413 came from the relay, so the body was forwarded rather than refused: {r!r}")
    else:
        expect(from_relay, f"the 413 should be the relay's own, with its problem body: {r!r}")


def check_metrics_withheld(c: Client) -> None:
    _, r = c.curl("/metrics")
    expect(r.status == 404, f"/metrics must not be served through the proxy: {r!r}")
    expect("sunrise_" not in r.body, "the proxy forwarded /metrics")
    status, body = local("/metrics")
    expect(status == 200 and "sunrise_build_info" in body, "the relay should serve /metrics on loopback")
    code, r = c.curl("", url=f"http://{c.target.address}:8443/metrics", max_time=5)
    expect(r.status == 0 and code != 0, f"the relay's own port must not be reachable from outside: {r!r}")


def check_readiness_withheld(c: Client) -> None:
    status, body = local("/ready", OPERATOR)
    expect(status == 200 and '"checks"' in body, f"the operator listener should be ready: {status} {body!r}")
    for path in ("/ready", "/api/v1/health?deep=1"):
        _, r = c.curl(path)
        expect("checks" not in r.body, f"{path} ran the readiness checks through the proxy: {r!r}")
    _, r = c.curl("/ready")
    expect(r.status == 404, f"/ready must not be served through the proxy: {r!r}")
    code, r = c.curl("", url=f"http://{c.target.address}:9464/ready", max_time=5)
    expect(r.status == 0 and code != 0, f"the operator port must not be reachable from outside: {r!r}")


CHECKS = [
    ("limits trip per client and ignore forged hops", lambda env: check_limits_per_client(env["a"], env["b"])),
    ("refusals are logged by the client's network", lambda env: check_logged_by_client_network(env["relay"], env["a"], env["b"])),
    ("the event stream is unbuffered and outlives the keep-alive", lambda env: check_event_stream(env["c"])),
    ("an oversize body is refused", lambda env: check_oversize_body(env["c"], env["at_proxy"])),
    ("/metrics is unreachable from outside", lambda env: check_metrics_withheld(env["c"])),
    ("readiness is unreachable from outside", lambda env: check_readiness_withheld(env["c"])),
]


def run_checks(env: dict) -> bool:
    ok = True
    for name, check in CHECKS:
        try:
            check(env)
            print(f"   ok    {name}")
        except Failure as e:
            ok = False
            print(f"   FAIL  {name}: {e}")
    return ok


def run_gateway(namespace: str, clients: dict[str, Client]) -> bool:
    print("== gateway")
    relay = ClusterRelay(namespace)
    try:
        relay.start()
        wait_for_proxy(clients["c"], None)
        ok = run_checks({**clients, "relay": relay, "at_proxy": False})
    except Failure as e:
        ok = False
        print(f"   FAIL  setup: {e}")
    finally:
        if not ok:
            print("--- relay log (gateway)")
            print(relay.log_text())
        relay.stop()
    return ok


def run_proxy(kind: str, binary: pathlib.Path, clients: dict[str, Client]) -> bool:
    print(f"== {kind}")
    workdir = pathlib.Path(tempfile.mkdtemp(prefix=f"sunrise-deploy-{kind}-"))
    relay = Relay(binary, workdir)
    proxy = None
    ok = True
    try:
        relay.start()
        proxy = start_proxy(kind, workdir, clients["c"].target.domain)
        wait_for_proxy(clients["c"], proxy)
        ok = run_checks({**clients, "relay": relay, "at_proxy": True})
    except Failure as e:
        ok = False
        print(f"   FAIL  setup: {e}")
    finally:
        if not ok:
            print(f"--- relay log ({kind})")
            print(relay.log_text() or "(none)")
            if proxy:
                print(f"--- {proxy} log")
                logs = docker("logs", proxy, check=False)
                print(logs.stdout + logs.stderr)
        if proxy:
            docker("rm", "-f", proxy, check=False)
        relay.stop()
        shutil.rmtree(workdir, ignore_errors=True)
    return ok


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--server", type=pathlib.Path, help="a built sunrise-server, to run behind --proxy")
    parser.add_argument("--proxy", choices=["caddy", "nginx", "all"], default="all")
    parser.add_argument("--gateway", metavar="HOST:PORT", help="a running Gateway's HTTPS listener, instead of --server")
    parser.add_argument("--namespace", default="sunrise", help="the chart's namespace, with --gateway")
    parser.add_argument("--domain", default="relay.test", help="the host name the relay is served on")
    parser.add_argument("--network", default=NETWORK, help="the Docker network the clients join, with --gateway")
    parser.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()

    if bool(args.server) == bool(args.gateway):
        parser.error("give one of --server and --gateway")
    if args.server and not args.server.is_file():
        print(f"no server binary at {args.server}", file=sys.stderr)
        return 2
    if shutil.which("docker") is None:
        print("docker is not on PATH", file=sys.stderr)
        return 2
    if args.server and (shutil.which("sudo") is None or run("sudo", "-n", "true", check=False).returncode != 0):
        print("this test needs sudo without a password: `sudo -n true` failed", file=sys.stderr)
        return 2

    if args.gateway:
        host, port = args.gateway.rsplit(":", 1)
        target = Target(args.domain, host, int(port))
        network = args.network
    else:
        target = Target(args.domain, GATEWAY, 443)
        network = NETWORK
    # The client network is a /16 the target is on.
    prefix = ".".join(target.address.split(".")[:2])
    clients = {name: Client(name, f"{prefix}.{host}", network, target) for name, host in CLIENTS.items()}
    if args.inside:
        kinds = ["caddy", "nginx"] if args.proxy == "all" else [args.proxy]
        results = [run_proxy(kind, args.server.resolve(), clients) for kind in kinds]
        return 0 if all(results) else 1

    if args.gateway:
        docker("pull", "-q", IMAGES["curl"])
        try:
            for client in clients.values():
                client.start()
            return 0 if run_gateway(args.namespace, clients) else 1
        finally:
            for client in clients.values():
                client.stop()

    for image in IMAGES.values():
        docker("pull", "-q", image)
    docker("network", "rm", NETWORK, check=False)
    docker("network", "create", "--subnet", SUBNET, "--gateway", BRIDGE, NETWORK)
    namespace = Namespace()
    try:
        namespace.start()
        for client in clients.values():
            client.start()
        return namespace.run_self()
    finally:
        for client in clients.values():
            client.stop()
        namespace.stop()
        docker("network", "rm", NETWORK, check=False)


if __name__ == "__main__":
    sys.exit(main())
