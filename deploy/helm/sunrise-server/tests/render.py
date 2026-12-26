#!/usr/bin/env python3
"""Lint the `sunrise-server` chart, render it, and check what it renders.

Six checks, none of which needs a cluster:

- `helm lint --strict` over every values file in `examples/`, and the values
  the `helm-kind` job installs;
- Chart.yaml's `org.opencontainers.image.source` annotation, which `helm push`
  publishes and GHCR links the chart's package by;
- each example rendered and validated by `kubeconform` against the Kubernetes
  schemas and the CRD schemas of the Gateway API, Cilium and the Prometheus
  operator, strict, so a misspelt field fails. A schema that does not download
  is retried for a while, then fails the run by that name; a manifest that
  breaks its schema fails at once. The examples are then validated again with
  the network blocked, so the cache this run leaves is enough for the next;
- the properties the chart promises, read from the rendered manifests: one
  replica and `Recreate` on SQLite, the config passed with `--config`, the
  event stream's route without a timeout, no route to the operator port, the
  security context, the probes;
- the alert rules and the dashboard rendered whole when asked for, and not
  otherwise (`promtool` tests the rules themselves, `tests/alerts_test.yaml`);
- every contradictory or missing value refused by `values.schema.json` at
  `helm template`, with a message naming the value.

CI runs it as the `helm-chart` job. Locally:

    python3 deploy/helm/sunrise-server/tests/render.py

Needs `helm` (3.x or 4.x) and `kubeconform` on PATH, or named with `--helm`
and `--kubeconform`; `--no-kubeconform` skips the schema validation, which
fetches schemas over the network. `--schema-cache DIR` keeps those schemas in
DIR, and a later run with the same DIR does not ask for them again. Exit 0
when every check passes, 1 when one fails, 2 when a tool is missing.
"""

from __future__ import annotations

import argparse
import contextlib
import http.server
import io
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from unittest import mock

CHART = pathlib.Path(__file__).resolve().parent.parent
# The shipped examples, and the values the `helm-kind` job installs.
EXAMPLES = sorted((CHART / "examples").glob("*.yaml")) + [CHART / "tests" / "kind-values.yaml"]

# How long the whole run may spend getting schemas, over every example, and the
# pauses between tries. CI's step stops at five minutes, and the rest of the
# script needs well under two. One try is cut off at `SCHEMA_TRY_SECS`:
# kubeconform sets no timeout of its own, so a stalled download would hang.
SCHEMA_BUDGET_SECS = 180
SCHEMA_TRY_SECS = 60
SCHEMA_PAUSES = (5, 10, 20, 40)

# How kubeconform 0.8.0 words a schema that did not arrive. A schema that does
# not exist reads "could not find schema", and is not worth asking for again.
DOWNLOAD_FAILED = (
    "failed downloading schema at",
    "error while downloading schema at",
    "failed parsing schema from",
)

# Where a schema comes from, each source pinned to one commit so a run is
# repeatable. It is one location that picks the source by API group, not two
# locations: kubeconform asks them in order and caches only what it finds, so a
# CRD would ask the Kubernetes schemas first, on every run, for a file that is
# not there. A CRD group missing from the list fails with "could not find
# schema". The text after the last brace must end in `json`, or kubeconform
# takes the whole for a base URL.
SCHEMAS = (
    "https://raw.githubusercontent.com/"
    '{{if eq .Group "gateway.networking.k8s.io" "cilium.io" "monitoring.coreos.com"}}'
    "datreeio/CRDs-catalog/d2e317b7e8745be8edec578f8fab731be1a4a345/"
    "{{.Group}}/{{.ResourceKind}}_{{.ResourceAPIVersion}}"
    "{{else}}"
    "yannh/kubernetes-json-schema/d1c4696e4196b30341bd6831f1eaead0585ce936/"
    "{{.NormalizedKubernetesVersion}}-standalone{{.StrictSuffix}}/"
    "{{.ResourceKind}}{{.KindSuffix}}"
    "{{end}}.json"
)
KUBERNETES_VERSION = "1.34.0"

# Added to the environment to block the network: nothing listens on port 1.
DEAD_PROXY = {name: "http://127.0.0.1:1" for name in ("HTTPS_PROXY", "https_proxy")}
DEAD_PROXY |= {"NO_PROXY": "", "no_proxy": ""}

# The smallest values that render: the five the chart cannot default.
REQUIRED = {
    "oidc": {"issuer": "https://auth.example.com", "clientId": "sunrise"},
    "gateway": {
        "hostname": "sunrise.example.com",
        "parentRefs": [{"name": "public", "namespace": "gateway-system"}],
    },
    "server": {"trustedProxyHops": 1},
}

POSTGRES = {
    "storage": {
        "mode": "postgres",
        "s3": {
            "endpoint": "https://s3.example.com",
            "bucket": "sunrise-blobs",
            "region": "us-east-1",
        },
    },
    "secrets": {
        "postgresUrl": "postgres://sunrise@db/sunrise",
        "s3AccessKeyId": "id",
        "s3SecretAccessKey": "secret",
    },
}

KEY = "ab" * 32


def merge(*layers: dict) -> dict:
    """Deep-merge `layers`, later ones winning, as Helm merges `-f` files."""
    out: dict = {}
    for layer in layers:
        for key, value in layer.items():
            if isinstance(value, dict) and isinstance(out.get(key), dict):
                out[key] = merge(out[key], value)
            else:
                out[key] = value
    return out


# Values the schema must refuse, and the value each refusal must name. A path
# is written `/a/b`, Helm 4's form; Helm 3 writes `a.b`, which is accepted too.
REFUSED: list[tuple[str, dict, list[str]]] = [
    (
        "nothing set",
        {},
        [
            "/oidc/issuer",
            "/oidc/clientId",
            "/gateway/hostname",
            "/gateway/parentRefs",
            "trustedProxyHops",
        ],
    ),
    (
        "a plaintext issuer",
        merge(REQUIRED, {"oidc": {"issuer": "http://auth.example.com"}}),
        ["/oidc/issuer"],
    ),
    (
        "two replicas on SQLite",
        merge(REQUIRED, {"replicaCount": 2}),
        ["/replicaCount"],
    ),
    (
        "a bucket on SQLite",
        merge(REQUIRED, {"storage": {"s3": {"endpoint": "https://s3.example.com"}}}),
        ["/storage/s3/endpoint"],
    ),
    (
        "Postgres without a bucket",
        merge(REQUIRED, {"storage": {"mode": "postgres"}}),
        ["/storage/s3/endpoint", "/storage/s3/bucket", "/storage/s3/region"],
    ),
    (
        "Postgres without its secrets",
        merge(REQUIRED, POSTGRES, {"secrets": {"postgresUrl": "", "s3AccessKeyId": ""}}),
        ["/secrets/postgresUrl", "/secrets/s3AccessKeyId"],
    ),
    (
        "encryption on Postgres",
        merge(
            REQUIRED,
            POSTGRES,
            {"storage": {"sqlite": {"encryption": {"enabled": True}}}},
        ),
        ["/storage/sqlite/encryption/enabled"],
    ),
    (
        "a SQLite backup on Postgres",
        merge(REQUIRED, POSTGRES, {"backup": {"enabled": True}}),
        ["/backup/enabled"],
    ),
    (
        "encryption with no key",
        merge(REQUIRED, {"storage": {"sqlite": {"encryption": {"enabled": True}}}}),
        ["/secrets/dbKey"],
    ),
    (
        "a key that is not 64 hex digits",
        merge(
            REQUIRED,
            {
                "storage": {"sqlite": {"encryption": {"enabled": True}}},
                "secrets": {"dbKey": "hunter2"},
            },
        ),
        ["/secrets/dbKey"],
    ),
    (
        "an existing Secret beside an inline key",
        merge(REQUIRED, {"secrets": {"existingSecret": "s", "dbKey": KEY}}),
        ["/secrets/dbKey"],
    ),
    (
        "a ServiceMonitor with no metrics Service",
        merge(REQUIRED, {"metrics": {"serviceMonitor": {"enabled": True}}}),
        ["/metrics/enabled"],
    ),
    (
        "the operator port on the API port",
        merge(REQUIRED, {"operator": {"port": 8443}}),
        ["/operator/port"],
    ),
    (
        "a ServiceMonitor the network policy admits no scraper for",
        merge(
            REQUIRED,
            {
                "metrics": {"enabled": True, "serviceMonitor": {"enabled": True}},
                "networkPolicy": {"cilium": {"enabled": True}},
            },
        ),
        ["/networkPolicy/cilium/metricsFrom"],
    ),
    (
        "APNs without its ids",
        merge(REQUIRED, {"push": {"apns": {"enabled": True}}, "secrets": {"apnsKey": "k"}}),
        ["/push/apns/keyId", "/push/apns/teamId"],
    ),
    (
        "APNs without its key",
        merge(
            REQUIRED,
            {"push": {"apns": {"enabled": True, "keyId": "ABCDE12345", "teamId": "FGHIJ67890"}}},
        ),
        ["/secrets/apnsKey"],
    ),
    (
        "no stated proxy hop count",
        {key: value for key, value in REQUIRED.items() if key != "server"},
        ["trustedProxyHops"],
    ),
    (
        "a list of proxy addresses to believe",
        merge(REQUIRED, {"server": {"trustedProxies": ["10.0.0.0/8"]}}),
        ["trustedProxies"],
    ),
    (
        "a misspelt key",
        merge(REQUIRED, {"storage": {"sqllite": {}}}),
        ["sqllite"],
    ),
]


class Checks:
    def __init__(self, helm: str) -> None:
        self.helm = helm
        self.failures: list[str] = []
        self.tmp = pathlib.Path(tempfile.mkdtemp(prefix="sunrise-chart-"))

    def fail(self, what: str) -> None:
        self.failures.append(what)
        print(f"FAIL {what}")

    def ok(self, what: str) -> None:
        print(f"ok   {what}")

    def values_file(self, name: str, values: dict) -> pathlib.Path:
        # JSON is YAML, so Helm reads it as a values file.
        path = self.tmp / f"{name.replace(' ', '-')}.json"
        path.write_text(json.dumps(values))
        return path

    def template(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [self.helm, "template", "t", str(CHART), *args],
            capture_output=True,
            text=True,
            timeout=120,
        )

    def render(self, values: dict, *show_only: str) -> str:
        args = ["-f", str(self.values_file("render", values))]
        for template in show_only:
            args += ["--show-only", f"templates/{template}"]
        done = self.template(*args)
        if done.returncode != 0:
            raise AssertionError(f"helm template failed: {done.stderr.strip()}")
        return done.stdout

    def expect(self, what: str, text: str, present: list[str], absent: list[str] = ()) -> None:
        missing = [p for p in present if p not in text]
        found = [a for a in absent if a in text]
        if missing or found:
            detail = "; ".join(
                [f"missing {m!r}" for m in missing] + [f"unexpected {f!r}" for f in found]
            )
            self.fail(f"{what}: {detail}")
        else:
            self.ok(what)


def lint(c: Checks) -> None:
    for example in EXAMPLES:
        done = subprocess.run(
            [c.helm, "lint", "--strict", str(CHART), "-f", str(example)],
            capture_output=True,
            text=True,
            timeout=120,
        )
        if done.returncode != 0:
            c.fail(f"helm lint with {example.name}: {done.stdout}{done.stderr}")
        else:
            c.ok(f"helm lint --strict with {example.name}")


def chart_metadata(c: Checks) -> None:
    # `helm push` derives `org.opencontainers.image.source` from `sources[0]`,
    # a path inside the repository, unless Chart.yaml's annotations set it;
    # GHCR links the published chart to the repository that annotation names.
    done = subprocess.run(
        [c.helm, "show", "chart", str(CHART)],
        capture_output=True,
        text=True,
        timeout=120,
    )
    if done.returncode != 0:
        c.fail(f"helm show chart: {done.stderr.strip()}")
        return
    c.expect(
        "Chart.yaml names the repository as the OCI image source",
        done.stdout,
        ["org.opencontainers.image.source: https://github.com/justin13888/Sunrise\n"],
    )


class Schemas:
    """Runs kubeconform with one schema cache and one time budget for the run."""

    def __init__(
        self,
        binary: str,
        cache: pathlib.Path,
        location: str = SCHEMAS,
        pauses: tuple[float, ...] = SCHEMA_PAUSES,
    ) -> None:
        cache.mkdir(parents=True, exist_ok=True)
        self.command = [binary, "-strict", "-summary", "-output", "json"]
        self.command += ["-kubernetes-version", KUBERNETES_VERSION, "-cache", str(cache)]
        self.command += ["-schema-location", location, "-"]
        self.pauses = pauses
        self.deadline = time.monotonic() + SCHEMA_BUDGET_SECS
        self.tries = 0

    def attempt(self, manifest: str, offline: bool = False) -> tuple[str, str]:
        """One run: `valid`, `invalid`, `download` or `error`, and the detail."""
        self.tries += 1
        limit = min(SCHEMA_TRY_SECS, max(1, self.deadline - time.monotonic()))
        try:
            done = subprocess.run(
                self.command,
                input=manifest,
                capture_output=True,
                text=True,
                timeout=limit,
                env=os.environ | DEAD_PROXY if offline else None,
            )
        except subprocess.TimeoutExpired:
            return "download", f"kubeconform did not finish in {limit:.0f}s, still downloading"
        try:
            report = json.loads(done.stdout)
        except json.JSONDecodeError:
            return "error", f"exit {done.returncode}: {done.stdout}{done.stderr}".strip()
        bad = report["resources"] or []
        detail = "\n".join(f"{r['kind']} {r['name']}: {r['msg']}" for r in bad)
        if any(r["status"] == "statusInvalid" for r in bad):
            return "invalid", detail
        if bad and all(r["msg"].startswith(DOWNLOAD_FAILED) for r in bad):
            return "download", f"{len(bad)} manifest(s) without a schema, the first {bad[0]['msg']}"
        if done.returncode != 0 or bad:
            return "error", detail or done.stderr.strip()
        return "valid", ", ".join(f"{n} {what}" for what, n in report["summary"].items())

    def validate(self, manifest: str) -> tuple[str, str]:
        """`attempt`, again after a pause while only downloads failed."""
        for pause in self.pauses:
            outcome, detail = self.attempt(manifest)
            if outcome != "download" or time.monotonic() + pause >= self.deadline:
                return outcome, detail
            print(f"a schema did not download, trying again in {pause}s: {detail}", flush=True)
            time.sleep(pause)
        return self.attempt(manifest)


def kubeconform(c: Checks, binary: str, cache: pathlib.Path | None = None) -> None:
    cache = cache or c.tmp / "schemas"
    schemas = Schemas(binary, cache)
    kept = len(list(cache.iterdir()))
    valid: dict[str, str] = {}
    for example in EXAMPLES:
        rendered = c.template("-f", str(example))
        if rendered.returncode != 0:
            c.fail(f"helm template with {example.name}: {rendered.stderr.strip()}")
            continue
        outcome, detail = schemas.validate(rendered.stdout)
        if outcome == "download":
            # The next example would ask the same server for the same files.
            c.fail(
                f"the schemas could not be downloaded, so {example.name} and what "
                f"follows it were not validated: {detail}"
            )
            return
        if outcome != "valid":
            c.fail(f"kubeconform with {example.name}: {detail}")
        else:
            c.ok(f"kubeconform with {example.name}: {detail}")
            valid[example.name] = rendered.stdout
    print(f"schemas: {kept} already cached, {len(list(cache.iterdir())) - kept} downloaded")

    # A misspelt field is refused, by a schema from each of the two sources. The
    # manifests are the last example's, so their schemas are cached by now.
    for kind, field in [("Deployment", "replicas"), ("HTTPRoute", "hostnames")]:
        what = f"kubeconform refuses a misspelt `{field}` in a {kind}"
        broken = rendered.stdout.replace(f"\n  {field}:", f"\n  {field}x:")
        outcome, detail = schemas.validate(broken)
        if outcome == "invalid" and f"'{field}x' not allowed" in detail:
            c.ok(what)
        elif outcome == "download":
            c.fail(f"{what}: the schemas could not be downloaded: {detail}")
        else:
            c.fail(f"{what}: {outcome}: {detail}")

    # What passed passes again from the cache alone, so a run that starts with
    # this cache makes no request. An empty cache shows the block is real. Both
    # have a time budget of their own, whatever the downloads used up.
    offline = Schemas(binary, cache)
    for name, manifest in valid.items():
        what = f"kubeconform with {name} from the cache alone"
        outcome, detail = offline.attempt(manifest, offline=True)
        if outcome == "valid":
            c.ok(what)
        else:
            c.fail(f"{what}: {outcome}: {detail}")
    what = "kubeconform with no cache and no network finds no schema"
    config_map = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n"
    outcome, detail = Schemas(binary, c.tmp / "schemas-none").attempt(config_map, offline=True)
    if outcome == "download":
        c.ok(what)
    else:
        c.fail(f"{what}: {outcome}: {detail}")


def schema_downloads(c: Checks, binary: str) -> None:
    """What is retried, against a local server: a failed download, nothing else."""
    refusals_left = {"flaky": 1, "down": 1000}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            kind = self.path.strip("/").removesuffix(".json")
            # 403 rather than 5xx, which kubeconform itself retries, slowly.
            status = 200
            if refusals_left.get(kind, 0) > 0:
                refusals_left[kind] -= 1
                status = 403
            elif kind == "missing":
                status = 404
            body = b'{"required": ["spec"]}' if kind == "strict" else b"{}"
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args: object) -> None:
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    location = f"http://127.0.0.1:{server.server_port}/{{{{.ResourceKind}}}}.json"
    try:
        for name, kinds, wanted, tries in [
            ("a failed download is retried", ["Flaky"], "valid", 2),
            ("downloads that keep failing fail the run", ["Down"], "download", 3),
            ("a broken manifest is not retried", ["Strict"], "invalid", 1),
            ("nor is one beside a failed download", ["Strict", "Down"], "invalid", 1),
            ("a schema that does not exist is not retried", ["Missing"], "error", 1),
        ]:
            cache = c.tmp / f"schemas-{'-'.join(kinds)}"
            schemas = Schemas(binary, cache, location, pauses=(0, 0))
            manifest = "---\n".join(
                f"apiVersion: v1\nkind: {kind}\nmetadata:\n  name: a\n" for kind in kinds
            )
            outcome, detail = schemas.validate(manifest)
            if (outcome, schemas.tries) == (wanted, tries):
                c.ok(f"schemas: {name}")
            else:
                c.fail(f"schemas: {name}: {outcome} after {schemas.tries} tries: {detail}")
    finally:
        server.shutdown()
        server.server_close()


class StalledSchemas(Schemas):
    """`Schemas` with a kubeconform that hangs, as it does on a stalled download."""

    made: list[StalledSchemas] = []

    def __init__(self, *args: object, **kwargs: object) -> None:
        super().__init__(*args, **kwargs)
        # Long past every limit below, but it ends, so a limit that is gone
        # fails the check instead of hanging it.
        self.command = [sys.executable, "-c", "import time; time.sleep(20)"]
        self.made.append(self)


def stalled_downloads(c: Checks) -> None:
    """The limits on a download that hangs, shortened to about a second each."""
    for name, budget, limit, pauses, tries in [
        ("a try that times out is a failed download, and retried", 60, 0.2, (0,), 2),
        ("the budget cuts a try short and ends the retries", 1, 60, (2,), 1),
    ]:
        with mock.patch.multiple(__name__, SCHEMA_BUDGET_SECS=budget, SCHEMA_TRY_SECS=limit):
            schemas = StalledSchemas("", c.tmp / f"schemas-stalled-{tries}", pauses=pauses)
            outcome, detail = schemas.validate("")
        if (outcome, schemas.tries) == ("download", tries):
            c.ok(f"schemas: {name}")
        else:
            c.fail(f"schemas: {name}: {outcome} after {schemas.tries} tries: {detail}")

    # The whole pass over the examples, its failures kept apart from this run's.
    name = "schemas: the first example without its schemas ends the pass"
    inner = Checks(c.helm)
    try:
        with (
            mock.patch.multiple(__name__, SCHEMA_BUDGET_SECS=1, Schemas=StalledSchemas),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            kubeconform(inner, "")
    finally:
        shutil.rmtree(inner.tmp, ignore_errors=True)
    tries = StalledSchemas.made[-1].tries
    wanted = f"the schemas could not be downloaded, so {EXAMPLES[0].name} and what"
    if tries == 1 and len(inner.failures) == 1 and inner.failures[0].startswith(wanted):
        c.ok(name)
    else:
        c.fail(f"{name}: {tries} tries, then {inner.failures}")


def rendered_properties(c: Checks) -> None:
    sqlite = merge(
        REQUIRED,
        {
            "storage": {"sqlite": {"encryption": {"enabled": True}}},
            "secrets": {"dbKey": KEY},
            "backup": {"enabled": True},
        },
    )
    deployment = c.render(sqlite, "deployment.yaml")
    c.expect(
        "SQLite: one replica, Recreate, the data volume, --config",
        deployment,
        [
            "replicas: 1\n",
            "type: Recreate",
            "claimName: t-sunrise-server-data",
            "- --config\n            - /etc/sunrise/sunrise.toml",
            "value: /etc/sunrise/sunrise.toml",
        ],
        ["RollingUpdate"],
    )
    # The relay's pod consumes the backup claim, so a WaitForFirstConsumer
    # StorageClass binds it at install and `helm install --wait` returns.
    c.expect(
        "backup: the relay's pod binds the backup claim, mounted by no container",
        deployment,
        ["- name: backup\n          persistentVolumeClaim:\n            claimName: t-sunrise-server-backup"],
        ["mountPath: /backup"],
    )
    c.expect(
        "no backup: the relay's pod names no backup claim",
        c.render(REQUIRED, "deployment.yaml"),
        [],
        ["t-sunrise-server-backup"],
    )
    c.expect(
        "pod: uid 10001, fsGroup, read-only root, no capabilities, /tmp",
        deployment,
        [
            "runAsNonRoot: true",
            "runAsUser: 10001",
            "runAsGroup: 10001",
            "fsGroup: 10001",
            "type: RuntimeDefault",
            "readOnlyRootFilesystem: true",
            "allowPrivilegeEscalation: false",
            "- ALL",
            "mountPath: /tmp",
            "automountServiceAccountToken: false",
        ],
    )
    c.expect(
        "probes, preStop and the grace period",
        deployment,
        [
            "startupProbe:",
            "livenessProbe:\n            httpGet:\n              path: /api/v1/health\n",
            "readinessProbe:\n            httpGet:\n              path: /ready\n              port: operator\n",
            "name: operator\n              containerPort: 9464\n",
            'command: ["/bin/sleep", "5"]',
            "terminationGracePeriodSeconds: 40",
        ],
    )
    c.expect(
        "the Secret is mounted outside the data volume, 0440",
        deployment,
        ["mountPath: /etc/sunrise/secrets", "defaultMode: 0440", "- key: db.key"],
    )
    c.expect(
        "the grace period follows shutdownGraceSecs",
        c.render(merge(REQUIRED, {"server": {"shutdownGraceSecs": 50}}), "deployment.yaml"),
        ["terminationGracePeriodSeconds: 65"],
    )

    config = c.render(sqlite, "configmap.yaml")
    c.expect(
        "SQLite config: data_dir, the key outside it, OIDC, a routable bind",
        config,
        [
            'listen = "0.0.0.0:8443"',
            'data_dir = "/var/lib/sunrise"',
            "encrypt = true",
            'key_file = "/etc/sunrise/secrets/db.key"',
            'oidc_issuer = "https://auth.example.com"',
            'oidc_client_id = "sunrise"',
            'trusted_proxy_hops = 1',
            'operator_listen = "0.0.0.0:9464"',
        ],
        ["backend =", "[blobs]", "[observability]"],
    )

    backup = c.render(sqlite, "backup-cronjob.yaml")
    c.expect(
        "backup: admin backup on the relay's node, onto its own volume",
        backup,
        [
            "sunrise-server admin --config /etc/sunrise/sunrise.toml backup",
            "topologyKey: kubernetes.io/hostname",
            "app.kubernetes.io/component: server",
            "claimName: t-sunrise-server-data",
            "claimName: t-sunrise-server-backup",
            "head -n -7",
        ],
    )

    routes = c.render(REQUIRED, "httproute.yaml")
    c.expect(
        "routes: the event stream without a timeout, the API with one, no operator port",
        routes,
        [
            "value: /api/v1/sync/events\n      timeouts:\n        request: 0s",
            "type: PathPrefix\n            value: /api\n      timeouts:\n        request: 60s",
            '- "sunrise.example.com"',
        ],
        ["/metrics", "/ready", "9464", "kind: Ingress"],
    )
    blobs = routes.split("name: t-sunrise-server-blobs", 1)[-1].split("---", 1)[0]
    c.expect(
        "blob downloads have their own, longer timeout; uploads stay on the API route",
        blobs,
        [
            "type: PathPrefix\n            value: /api/v1/blobs\n          method: GET\n"
            "      timeouts:\n        request: 30m",
        ],
        ["PUT", "POST"],
    )

    postgres = merge(
        REQUIRED,
        POSTGRES,
        {"replicaCount": 3, "metrics": {"enabled": True}},
    )
    deployment = c.render(postgres, "deployment.yaml")
    c.expect(
        "Postgres: replicas allowed, a rolling update, no data volume",
        deployment,
        ["replicas: 3", "type: RollingUpdate", "maxUnavailable: 0", "- key: postgres.url"],
        ["Recreate", "claimName", "mountPath: /var/lib/sunrise"],
    )
    config = c.render(postgres, "configmap.yaml")
    c.expect(
        "Postgres config: the URL file, the bucket",
        config,
        [
            'backend = "postgres"',
            'postgres_url_file = "/etc/sunrise/secrets/postgres.url"',
            'backend = "s3"',
            's3_bucket = "sunrise-blobs"',
            's3_credentials_file = "/etc/sunrise/secrets/s3.toml"',
        ],
        ["data_dir"],
    )
    secret = c.render(postgres, "secret.yaml")
    c.expect(
        "the chart's Secret holds the S3 key pair as TOML",
        secret,
        ['access_key_id = "id"', 'secret_access_key = "secret"', "postgres.url:"],
    )
    service = c.render(postgres, "service.yaml")
    c.expect(
        "the operator port is scraped through a Service of its own",
        service,
        ["name: t-sunrise-server-metrics", "port: 9464", "targetPort: operator"],
    )
    c.expect(
        "the API Service has no operator port",
        service.split("name: t-sunrise-server-metrics", 1)[0],
        ["port: 8443"],
        ["9464"],
    )

    policy = c.render(
        merge(REQUIRED, {"networkPolicy": {"cilium": {"enabled": True}}}),
        "ciliumnetworkpolicy.yaml",
    )
    c.expect(
        "the network policy admits the kubelet, and no scraper, to the operator port",
        policy.split("readiness probe", 1)[-1],
        ["- host\n", 'port: "9464"'],
        ["- ingress\n", "fromEndpoints"],
    )

    existing = c.render(
        merge(
            REQUIRED,
            {
                "storage": {"sqlite": {"encryption": {"enabled": True}}},
                "secrets": {"existingSecret": "mine"},
            },
        )
    )
    c.expect(
        "with existingSecret, no Secret is created and that one is mounted",
        existing,
        ["secretName: mine"],
        ["kind: Secret"],
    )

    toml = c.render(
        merge(REQUIRED, {"oidc": {"clientId": 'a"b\\c'}, "limits": {"meta_per_min": 30}}),
        "configmap.yaml",
    )
    c.expect(
        "strings are escaped, limits pass through",
        toml,
        ['oidc_client_id = "a\\"b\\\\c"', "[limits]", "meta_per_min = 30"],
    )


def alerts_and_dashboard(c: Checks) -> None:
    """Both files reach the cluster whole, and neither unless asked for."""
    off = c.render(merge(REQUIRED, {"metrics": {"enabled": True}}))
    c.expect("no alert rules or dashboard by default", off, [], ["PrometheusRule", "grafana_dashboard"])

    values = {
        "metrics": {
            "prometheusRule": {"enabled": True, "labels": {"release": "prom"}},
            "dashboard": {"enabled": True},
        }
    }
    rule = c.render(merge(REQUIRED, values), "prometheusrule.yaml")
    alerts = (CHART / "files" / "alerts.yaml").read_text()
    c.expect(
        "the PrometheusRule carries every alert, and the ruleSelector's label",
        rule,
        ["release: prom", "{{ $labels.reason }}"]
        + [line.strip()[2:] for line in alerts.splitlines() if "- alert:" in line],
    )
    board = c.render(merge(REQUIRED, values), "dashboard-configmap.yaml")
    body = board.split("sunrise-relay.json: |-\n", 1)[-1]
    wanted = json.loads((CHART / "files" / "dashboard.json").read_text())
    if 'grafana_dashboard: "1"' in board and json.loads(body) == wanted:
        c.ok("the dashboard ConfigMap holds the shipped dashboard, labelled for the sidecar")
    else:
        c.fail("the dashboard ConfigMap does not hold files/dashboard.json, or lost its label")


def refusals(c: Checks) -> None:
    for name, values, names in REFUSED:
        done = c.template("-f", str(c.values_file(name, values)))
        if done.returncode == 0:
            c.fail(f"refused: {name}: helm template succeeded")
            continue
        err = done.stderr
        missing = [
            n
            for n in names
            if n not in err and n.strip("/").replace("/", ".") not in err
        ]
        if missing:
            c.fail(f"refused: {name}: the error does not name {missing}: {err.strip()}")
        else:
            c.ok(f"refused: {name}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--helm", default="helm")
    parser.add_argument("--kubeconform", default="kubeconform")
    parser.add_argument("--no-kubeconform", action="store_true")
    parser.add_argument("--schema-cache", type=pathlib.Path, metavar="DIR")
    args = parser.parse_args()

    tools = [args.helm] + ([] if args.no_kubeconform else [args.kubeconform])
    for tool in tools:
        if shutil.which(tool) is None:
            print(f"{tool} not found", file=sys.stderr)
            return 2

    c = Checks(args.helm)
    try:
        lint(c)
        chart_metadata(c)
        if not args.no_kubeconform:
            schema_downloads(c, args.kubeconform)
            stalled_downloads(c)
            kubeconform(c, args.kubeconform, args.schema_cache)
        try:
            rendered_properties(c)
        except AssertionError as e:
            c.fail(str(e))
        alerts_and_dashboard(c)
        refusals(c)
    finally:
        shutil.rmtree(c.tmp, ignore_errors=True)

    if c.failures:
        print(f"\n{len(c.failures)} check(s) failed", file=sys.stderr)
        return 1
    print("\nevery chart check passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
