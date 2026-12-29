---
status: accepted
---

# Self-Hosting

A first-class deployment topology, not a charity afterthought. This is the one
page for running the relay, whichever way you run it:

1. [Requirements](#requirements), and what ships.
2. [Sign-in with Zitadel](#sign-in-with-zitadel): the OIDC application every
   multi-user relay needs, and the two values it gives you.
3. Then one of [Docker](#docker) on a host behind a reverse proxy, or
   [Helm on Kubernetes](#helm-on-kubernetes) behind a Gateway.
4. [Connecting the apps and the CLI](#connecting-the-apps-and-the-cli): the
   server URL is all a user enters.

The rest is reference that applies to every deployment: the
[`sunrise.toml` keys](#config-sunrisetoml), stopping and health, Postgres and
object-store scale-out, the admin CLI, encryption, backup and upgrade, and
[troubleshooting by exit code and log event](#troubleshooting).

## Requirements

- **What ships.** One binary, `sunrise-server`; one config file,
  `sunrise.toml`; the OCI image `ghcr.io/justin13888/sunrise-server:<version>`
  (`linux/amd64`), where `<version>` is the core train's, released by a
  `core-v<version>` tag ([ADR-0064](../11-adr/0064-two-version-trains.md)); and
  the Helm chart in
  [`deploy/helm/sunrise-server`](../../deploy/helm/sunrise-server/). Before a
  release has published the image, `docker build -t
  ghcr.io/justin13888/sunrise-server:0.2.0 .` in a checkout builds the same
  one.
- **A host.** 1 vCPU, 1 GB RAM, 20 GB disk for a ≤10-user instance.
- **TLS terminates in front of the relay**, at a reverse proxy or a Gateway.
  The binary has no ACME client and no certificate loading of any kind; a
  `[tls]` block is rejected by the config parser rather than silently ignored,
  precisely so nobody believes they are serving HTTPS when they are not.
  "Reverse proxy" below walks through the two tested configurations that ship
  in `deploy/`; the chart routes through a Gateway API Gateway.
- **An OIDC issuer** for any relay more than one person uses, or that listens
  anywhere but loopback (see "Refusals"). Zitadel is the one this page walks
  through; any issuer that signs JWT access tokens carrying the client id in
  `aud` works.
- Outbound network for the OIDC issuer's discovery and JWKS documents (HTTPS
  only — `HttpsFetch` refuses a plaintext URL before dialling).

## Sign-in with Zitadel

The relay verifies each request's bearer itself, against the issuer's published
keys, so the issuer must hand the apps a **JWT** access token whose `aud`
carries the client id. The apps and the CLI are public clients: they sign in
through the system browser with PKCE and no client secret, catch the redirect
on a loopback port, and keep a refresh token. In the Zitadel console:

1. **Create a project**, e.g. `Sunrise`. If you turn on its *Check
   authorization on Authentication*, every user needs a grant on the project;
   left off, anyone in the instance may sign in (and `allow_signup` decides
   whether they get an account).
2. **Add an application** to it of type **Native**.
3. **Authentication method: PKCE.**
4. **Redirect URI: `http://127.0.0.1/callback`**, with **Development mode**
   on: Zitadel refuses an `http://` redirect URI without it, and loopback is
   where the clients listen. Each sign-in listens on a free port and sends
   `http://127.0.0.1:<port>/callback` (RFC 8252 §7.3). Whether Zitadel matches
   that against the port-less registration is not yet confirmed
   ([#1379](https://github.com/justin13888/Sunrise/issues/1379)); a sign-in
   the console refuses with an invalid redirect URI is that.
5. **Grant types: Authorization Code and Refresh Token.** The clients ask for
   `openid offline_access`; without the refresh grant a sign-in lasts one
   access token's lifetime.
6. **Token settings: Auth Token Type JWT.** Zitadel's default is an opaque
   bearer the relay cannot verify, and every request then fails
   `AUTH_TOKEN_INVALID`.

Two values come out of it:

| Zitadel | `sunrise.toml` | Helm value |
|---|---|---|
| The instance's domain, exactly as its `/.well-known/openid-configuration` gives `issuer` (`https://<instance>.zitadel.cloud`, or your own domain), no trailing slash | `[auth] oidc_issuer` | `oidc.issuer` |
| The application's **Client ID**, on the application's page (not the project's Resource ID) | `[auth] oidc_client_id` | `oidc.clientId` |

The relay publishes both at `GET /api/v1/meta`, which is where the clients read
them. Recovering an account's key from the relay asks for a recent sign-in and
reads `auth_time`, `acr` and `amr` from the access token; whether Zitadel's JWT
access tokens carry them is the other half of
[#1379](https://github.com/justin13888/Sunrise/issues/1379).

## Docker

The image runs the relay as uid and gid `10001`, keeps its data at
`/var/lib/sunrise`, and reads `/etc/sunrise/sunrise.toml` with no flag. Its
`HEALTHCHECK` runs `sunrise-server healthcheck` against the configured listener.
On a Linux host, the simplest shape is the one the `Deploy test` CI job boots:
the relay on the host's loopback, and one of the shipped proxies in front of it
(see "Reverse proxy").

```toml
# /etc/sunrise/sunrise.toml
[server]
trusted_proxy_hops = 1                # the proxy on this host
operator_listen    = "127.0.0.1:9464"  # readiness and metrics; the Caddyfile asks it

[auth]
oidc_issuer    = "https://sunrise-abc123.zitadel.cloud"
oidc_client_id = "312345678901234567"

[storage]
data_dir = "/var/lib/sunrise"
encrypt  = true
key_file = "/etc/sunrise/db.key"
```

```sh
openssl rand -hex 32 | sudo tee /etc/sunrise/db.key > /dev/null
sudo chown 10001:10001 /etc/sunrise/db.key && sudo chmod 600 /etc/sunrise/db.key
docker volume create sunrise-data
docker run -d --name sunrise --restart unless-stopped \
  --network host --stop-timeout 30 \
  -v sunrise-data:/var/lib/sunrise \
  -v /etc/sunrise/sunrise.toml:/etc/sunrise/sunrise.toml:ro \
  -v /etc/sunrise/db.key:/etc/sunrise/db.key:ro \
  ghcr.io/justin13888/sunrise-server:0.2.0
docker exec sunrise sunrise-server admin doctor
```

- `--network host` keeps the default `listen`, `127.0.0.1:8443`, and the
  operator listener reachable from the host and from nothing else.
- Every secret file is held to the [secret-file rule](#secret-files), so the
  key is owned by `10001` and mode `600`; a key that fails it exits 78 and names
  the wrong bits.
- `data_dir` must be named in the config *and* bound to named storage: the
  image's `VOLUME` otherwise gives each `docker run` a fresh anonymous volume.
- `--stop-timeout 30` lets the 25 s drain finish (Docker's default is 10 s).
- Back the key up apart from the host, and schedule `sunrise-server admin
  backup` through `docker exec` into a directory on a volume of its own (see
  "Backup").
- Upgrade by pulling the next tag and recreating the container with the same
  volume; see "Upgrade" for what the first start does.

## Helm on Kubernetes

The chart at [`deploy/helm/sunrise-server`](../../deploy/helm/sunrise-server/)
runs the relay as a Deployment behind Gateway API HTTPRoutes: SQLite on one
replica by default, or several replicas over Postgres with attachments in an S3
bucket. It needs Kubernetes 1.29 or later, the Gateway API CRDs and a Gateway
with an HTTPS listener whose `allowedRoutes` admits the release's namespace,
and, in SQLite mode, a StorageClass that provisions `ReadWriteOnce` volumes. It
renders no Ingress.

`values.schema.json` checks every value, and `helm template` or `helm install`
refuses, naming the key, when one of `oidc.issuer`, `oidc.clientId`,
`gateway.hostname` or `gateway.parentRefs` is missing, or two values contradict
each other (Postgres mode without a bucket, a key set both inline and through
`existingSecret`).

### Install

```sh
kubectl create namespace sunrise
kubectl -n sunrise create secret generic sunrise-secrets \
  --from-literal=db.key="$(openssl rand -hex 32)"
helm install sunrise-server oci://ghcr.io/justin13888/charts/sunrise-server \
  --version 0.2.0 -n sunrise -f values.yaml
```

Publishing the chart to `oci://ghcr.io/justin13888/charts` from each `core-v*`
tag is [#1375](https://github.com/justin13888/Sunrise/issues/1375); until a
release has pushed it, install the same chart from a checkout with `helm
install sunrise-server ./deploy/helm/sunrise-server -n sunrise -f values.yaml`.
Name the release `sunrise-server`, as here, and every object is called
`sunrise-server`; any other release name is prefixed to it. `helm install`
prints the server URL and the checks to run.

### A minimal values file

```yaml
oidc:
  issuer: https://sunrise-abc123.zitadel.cloud   # see "Sign-in with Zitadel"
  clientId: "312345678901234567"                 # quoted: a number would not validate

gateway:
  hostname: sunrise.example.com
  parentRefs:
    - name: public                               # your Gateway
      namespace: gateway-system
      sectionName: https                         # its HTTPS listener

storage:
  sqlite:
    encryption:
      enabled: true                              # db.key from the Secret above

secrets:
  existingSecret: sunrise-secrets

server:
  trustedProxyHops: 1                            # the Gateway, and nothing in front of it

backup:
  enabled: true
```

[`examples/sqlite.yaml`](../../deploy/helm/sunrise-server/examples/sqlite.yaml)
adds metrics, a ServiceMonitor, the alerts, the dashboard and the network
policy;
[`examples/postgres.yaml`](../../deploy/helm/sunrise-server/examples/postgres.yaml)
is the scaled topology with APNs.
[`values.yaml`](../../deploy/helm/sunrise-server/values.yaml) documents every
value. The chart renders them into `sunrise.toml` in a ConfigMap; the sections
below are the reference for what each key does.

### SQLite or Postgres

| | `storage.mode: sqlite` (default) | `storage.mode: postgres` |
|---|---|---|
| Database | `sunrise.db` on a `ReadWriteOnce` claim, `sunrise-server-data`, kept on `helm uninstall` | The database `postgres.url` names |
| Attachments | `blobs/` on the same claim | The `storage.s3` bucket, required |
| Replicas | Exactly 1, whatever `replicaCount` says | `replicaCount` |
| Rollout | `Recreate`: the old pod stops before the new one starts, because the relay locks its data dir ("One relay per data dir") | Rolling, one surge pod, none unavailable |
| Encryption at rest | `storage.sqlite.encryption.enabled` and `db.key` | Postgres's own |
| Backup | The chart's CronJob (below) | Postgres's tooling and the bucket's |

Both run the pod as uid `10001` with `fsGroup` `10001`, a read-only root
filesystem (an `emptyDir` at `/tmp`), no privilege escalation and every
capability dropped, with
`--config /etc/sunrise/sunrise.toml` and `SUNRISE_CONFIG` naming the same file
so `kubectl exec ... sunrise-server admin` finds it. Probes are startup and
liveness on `/api/v1/health` (the startup probe allows 5 minutes for
migrations or a first encryption) and readiness on `/ready` at the operator
port. A stop is a 5 s `preStop` sleep, so the Gateway stops routing first, then the
drain; `terminationGracePeriodSeconds` is `server.shutdownGraceSecs` plus 15.

### Secrets

Every secret file is a key of one Secret, mounted read-only at
`/etc/sunrise/secrets` with mode `0440` and the pod's `fsGroup` as its group,
which the [secret-file rule](#secret-files) accepts. Make it yourself and name
it in `secrets.existingSecret`, or set the values in `secrets.*` and the chart
creates it; setting both is refused.

| Key | Needed when | Holds |
|---|---|---|
| `db.key` | `storage.sqlite.encryption.enabled` | 64 hex digits, `openssl rand -hex 32` |
| `postgres.url` | Postgres mode | One connection URL, password included |
| `postgres-ca.pem` | `storage.postgres.tls` | The database's CA |
| `s3.toml` | Postgres mode | `access_key_id` and `secret_access_key` |
| `s3-ca.pem` | `storage.s3.tls` | The store's private CA |
| `apns.p8` | `push.apns.enabled` | The `.p8` key Apple issued |

Back `db.key` up outside the cluster: it is the only way into the database and
every backup of it.

### Gateway API on Cilium

The chart renders three HTTPRoutes on `gateway.hostname`, all to the Service's
port `8443`:

| Route | Matches | Request timeout |
|---|---|---|
| `sunrise-server-events` | `/api/v1/sync/events` | `0s`, none: the event stream stays open, with a keep-alive every 15 s |
| `sunrise-server-blobs` | `GET /api/v1/blobs` | `gateway.blobDownloadTimeout` (30 m), for a client of `core-v0.2.0`, which reads a whole attachment in one response |
| `sunrise-server-api` | `/api` | `gateway.requestTimeout` (60 s) |

Nothing routes readiness or `/metrics`: both are on the operator port
(`operator.port`, `9464`), a container port of its own that this Service does
not have.

**`server.trustedProxyHops` has no default, and the chart does not install
without it.** It is how many proxies between a client and the pod add an entry
to `X-Forwarded-For`: `1` for the Gateway alone, `2` with a load balancer in
front of it that adds its own (a plain TCP load balancer adds none). Too low,
every user shares one rate-limit bucket; too high, a client can write the
address the relay counts it by. The count trusts the network, so nothing but
the Gateway may reach the pods' API port. With `networkPolicy.cilium.enabled`, a
CiliumNetworkPolicy enforces that: it admits only the Gateway to the API port,
only `networkPolicy.cilium.metricsFrom` to the operator port, and the kubelet's
probes to both.

### Metrics

The operator listener serves `/metrics` on port `9464` in every install (see
"Operator surfaces"). `metrics.enabled` puts it behind a Service of its own,
`sunrise-server-metrics`, that no route reaches; `metrics.serviceMonitor.enabled` renders a Prometheus Operator
ServiceMonitor for it. [`metrics.md`](./metrics.md) lists the series.

`metrics.prometheusRule.enabled` installs the alert rules as a PrometheusRule,
and `metrics.dashboard.enabled` the Grafana dashboard as a ConfigMap labelled
`grafana_dashboard: "1"`, which the Grafana chart's dashboard sidecar loads.
Give both, and the ServiceMonitor, the labels your Prometheus selects on
(`release: <name>` for kube-prometheus-stack) with their `labels` value. See
"Alerts and dashboard" for what they hold.

### Backups on Kubernetes

`backup.enabled` (SQLite mode) renders a CronJob, `sunrise-server-backup`, that
runs `sunrise-server admin backup` on `backup.schedule` (03:17 daily) into a
directory per run, `sunrise-<UTC time>`, on a claim of its own,
`sunrise-server-backup`, and deletes all but the newest `backup.keep` after a
run succeeds. The data volume is `ReadWriteOnce`, so the job is pinned to the
node the server pod runs on; the backup is taken while the relay serves (see
"Backup"). Take one by hand before an upgrade:

```sh
kubectl -n sunrise create job --from=cronjob/sunrise-server-backup pre-upgrade
```

The backup claim lives in the cluster beside the data: copy it off the
cluster as well.

To restore the newest one, stop the relay, run
[`restore-pod.yaml`](../../deploy/helm/restore-pod.yaml), which does what
"Restore" below says inside a pod that mounts both claims, and start the relay
again. Set the pod's image to your version first:

```sh
kubectl -n sunrise scale deployment/sunrise-server --replicas=0
kubectl -n sunrise wait --for=delete pod -l app.kubernetes.io/component=server --timeout=120s
kubectl -n sunrise apply -f deploy/helm/restore-pod.yaml
kubectl -n sunrise wait --for=jsonpath='{.status.phase}'=Succeeded pod/sunrise-restore --timeout=30m
kubectl -n sunrise logs sunrise-restore
kubectl -n sunrise delete pod sunrise-restore
kubectl -n sunrise scale deployment/sunrise-server --replicas=1
kubectl -n sunrise exec deployment/sunrise-server -- sunrise-server admin doctor
```

The log names the backup it restored and the directory in the data volume that
holds what was there before; delete that directory once the relay is verified.
CI runs these steps on kind.

### Upgrading the chart

```sh
helm upgrade sunrise-server oci://ghcr.io/justin13888/charts/sunrise-server \
  --version <next> -n sunrise -f values.yaml
```

- Take a backup first (above). The new image migrates the database on its first
  start ("Upgrade"), and an older one refuses a migrated database, so `helm
  rollback` across a migration needs the backup restored as well.
- SQLite mode stops the old pod before the new one starts: expect the relay to
  be away for one pod start, and the clients to reconnect on their own.
- Postgres mode rolls one pod at a time, except across a release that adds a
  Postgres migration: scale to 0, upgrade, then scale back
  ("Several nodes over Postgres" §Rolling restart).
- A changed value restarts the pod: the config and the chart-created Secret are
  checksummed into the pod template. A changed `existingSecret` is not seen
  until the pod restarts: `kubectl -n sunrise rollout restart
  deployment/sunrise-server`.
- The data claim is kept on `helm uninstall`, so reinstalling under the same
  release name finds the same database.

## Connecting the apps and the CLI

The server URL is all a user enters: `https://<gateway.hostname>`, or the
proxy's domain. The clients read the issuer and client id from the relay's
`GET /api/v1/meta` when they sign in.

- **macOS and iOS:** in Settings, enter the URL as *Relay URL* under *Sync*,
  then *Sign in…*. The issuer and client id under *Advanced* stay empty;
  anything typed there wins over what the relay publishes.
- **CLI:** `SUNRISE_SYNC_URL=https://sunrise.example.com sunrise login`.
  `SUNRISE_OIDC_ISSUER` and `SUNRISE_OIDC_CLIENT_ID` override what the relay
  publishes, and are needed only for a relay that publishes none.

A relay with no issuer configured publishes none, and the app says so rather
than guessing one.

## Config (`sunrise.toml`)

The server resolves the config file in this order: `--config <path>` (also
`-c <path>` and `--config=<path>`) → `$SUNRISE_CONFIG` → `./sunrise.toml` →
`/etc/sunrise/sunrise.toml`. **First found wins.**

A path named by the flag or the env var that cannot be read is a fatal error
with exit code 78 (`EX_CONFIG`): naming a file is how an operator says the
defaults are wrong, so falling back to them would run a server nobody asked
for. Finding *no* config at all is **not** an error — the server then runs on
its defaults, which bind loopback in single-tenant mode. A config that parses
but describes an unsafe server (see "Refusals" below) also exits 78.

Every key is optional and overlays the defaults, so a file that sets one key
changes one thing.

```toml
[server]
listen           = "0.0.0.0:443"          # default "127.0.0.1:8443"
allowed_origins  = ["https://app.example.com"]   # browser origins; must be scheme-qualified
max_body_bytes   = 2097152                # default 2 MiB
shutdown_grace_secs = 25                  # default 25; how long SIGTERM waits for
                                          # in-flight requests; at least 1 (0 is refused)
trusted_proxy_hops = 1                    # default 0; how many proxies in front of the relay
                                          # add an address to X-Forwarded-For
operator_listen  = "127.0.0.1:9464"       # optional; a second listener serving only GET /ready
                                          # and GET /metrics; never the `listen` address

[auth]
oidc_issuer        = "https://auth.example.com"  # must be https
oidc_client_id     = "sunrise"                   # tokens must carry it in `aud`
allow_signup       = false                # default true
require_device_sig = true                 # default: on with an issuer, off without one;
                                          # true without an issuer is refused, and false
                                          # with one logs srv.start.device_sig_optional
token_leeway_secs  = 60                   # clock-skew allowance on exp/nbf
jwks_ttl_secs      = 300                  # cache TTL for a JWKS with no cache headers

[storage]
data_dir = "/var/lib/sunrise"             # expands to <dir>/sunrise.db and <dir>/blobs, and
                                          # holds <dir>/sunrise.lock while a relay runs
                                          # unset = ephemeral in-memory (tests only; warned
                                          # at startup as srv.start.in_memory)
busy_timeout_ms = 5000                    # default 5000; how long SQLite waits on another
                                          # process's lock before failing; 0 fails at once
gc_grace_days = 30                        # default 30, and never less; a removed file is kept
                                          # this long, and until every device in use that could
                                          # be bringing it back has been heard from
account_delete_grace_days = 30            # default 30; from a confirmed account deletion to
                                          # its erasure
pending_upload_ttl_hours = 24             # default 24; an upload untouched this long is swept
maintenance_interval_secs = 3600          # default 3600; how often the maintenance pass runs
encrypt  = true                           # default false; SQLCipher-encrypt sunrise.db at rest
key_file = "/etc/sunrise/db.key"          # required with encrypt; 64 hex digits, mode 0600,
                                          # outside data_dir (openssl rand -hex 32)
backend  = "sqlite"                       # default "sqlite"; "postgres" runs the relay as
                                          # several nodes (see "Several nodes over Postgres")
postgres_url_file = "/etc/sunrise/pg.url" # postgres only, and required there; one connection
                                          # URL, mode 0600
postgres_ca_file  = "/etc/sunrise/pg-ca.pem"  # postgres only, optional; set = every connection
                                          # is TLS, verified against these PEM roots alone

[limits]                                  # api.md §Rate limits; every key defaults
enabled              = true               # false turns every limit off (load tests only)
probe_per_min        = 120                # per client address: /health, /metrics
meta_per_min         = 60                 #   /meta
bootstrap_per_min    = 10                 #   POST /accounts, POST /devices
account_per_min      = 60                 #   account and device management
blob_per_min         = 2816               #   /blobs/*, one request per 256 KiB chunk
sync_per_min         = 12000              #   /sync/*, a backstop for a shared address
pairing_per_min      = 600                #   /pairing/*
failed_auth_per_5min = 20                 # 401s per address before its credentials are
                                          # refused unverified
sync_requests_per_min = 1200              # per device, across /sync/*
ops_per_sec          = 50                 # per device; bursts to ten seconds' worth
blob_upload_bytes_per_min   = 67108864    # per device (64 MiB)
blob_download_bytes_per_min = 268435456   # per device (256 MiB)
open_uploads         = 16                 # per account, between init and finalize
sessions_per_5min    = 10                 # per device
streams              = 4                  # event streams per device at once
pair_attempts_per_hour = 10               # per account: pairings opened, and codes looked up
pair_attempts_per_day  = 30
pair_attempts_per_address_per_hour = 60   # per client address

[push.apns]                               # optional; absent = no wake-up pushes
key_path    = "/etc/sunrise/AuthKey_ABC123DEFG.p8"   # the .p8 key Apple issued; mode 0600
key_id      = "ABC123DEFG"                # the key's 10-character Key ID (JWT `kid`)
team_id     = "DEF123GHIJ"                # 10-character Apple Developer Team ID (JWT `iss`)
topic       = "net.justinchung.sunrise"           # the app's bundle id, sent as `apns-topic`
environment = "production"                # "sandbox" for development builds' tokens

[observability]                           # optional; absent = no tracing
endpoint     = "http://127.0.0.1:4318/v1/traces"   # required; the collector's OTLP/HTTP
                                          # traces URL, used verbatim; http:// or https://
sample_ratio = 0.01                       # default 0.01; 0.0 to 1.0, and also the cap on
                                          # what a client's traceparent can ask for
service_name = "sunrise-server"           # default "sunrise-server"; `service.name`
deployment   = "production"               # optional; `deployment.environment.name`
```

`[observability]` exports OpenTelemetry traces of the relay's requests, sync
streams and push deliveries to a collector over OTLP/HTTP (protobuf bodies),
redacted by construction: no span carries an id, a token, a path or a body
([`observability.md`](./observability.md) §Tracing lists what each span holds).
`endpoint` turns export on, and the table is refused without it. `sample_ratio`
defaults to the 1% production figure; a staging relay that wants every trace
sets `1.0`. A client's `traceparent` joins its trace to the
relay's and can lower that ratio, never raise it. Plain `http://` suits a
collector on the same host; send to one elsewhere over `https://`. The
exporter also honours the standard `OTEL_EXPORTER_OTLP_TRACES_HEADERS` for a
collector that wants an authorization header, and the `OTEL_BSP_*` batch
settings. Without the table no exporter is built and no span is recorded.

`operator_listen` opens a second listener that serves `GET /ready` and
`GET /metrics` and nothing else (see "Operator surfaces"): on loopback for a
proxy and a scraper on the same host, or on `0.0.0.0` for a Kubernetes pod the
kubelet probes and Prometheus scrapes on the pod IP. Unset, readiness is served
nowhere. It reads the same registry as the main listener, has
no authentication, rate limit or CORS policy, and is bound before the relay
serves, so a port already taken stops the start (exit 1, `srv.start.failed`
naming the address). Keep it off every routed path: expose it as its own
container port, route only the main port through the Service or Gateway, and
let a network policy admit the scraper alone. The operator listener stops when
the main listener has drained.

`[push.apns]` turns on content-less wake-ups for iOS devices that have no event
stream open (see [`push-notifications.md`](./push-notifications.md)). Written at
all, it is written whole: every key is required, `environment` has no default
because a development build's tokens only work against the sandbox gateway,
and `[push.fcm]` or any other provider table is rejected as unknown. The key
file is held to the [secret-file rule](#secret-files): `chmod 600` (or `400`)
and owned by the user the relay runs as. Leave it out of backups of the data dir; it is
config, and a leaked copy signs pushes for the app. Without `[push]`, the
server logs `srv.push.disabled` once at startup and sends nothing.

Setting **both** `oidc_issuer` and `oidc_client_id` is what installs the JWKS
verifier. With either missing the server stays single-tenant, where every
caller maps to the same account.

### Refusals

The server exits 78 rather than starting, when:

| Condition | Why |
|---|---|
| Single-tenant and `listen` is not loopback | Publishes one shared account namespace to the network |
| `oidc_issuer` set without `oidc_client_id` | Tokens could not be audience-checked |
| `oidc_issuer` is not `https://` | Bearer tokens over plaintext |
| `require_device_sig` without an issuer | Device signatures are meaningless under the self-host verifier |
| An origin is `*` or not scheme-qualified | Ambiguous CORS |
| `max_body_bytes = 0` | Rejects every request |
| A `[limits]` value is `0` (the error names the key) | Refuses everything that limit covers; `enabled = false` is how limits are turned off |
| `trusted_proxies` is set | An unknown key: the relay counts proxies (`trusted_proxy_hops`) and takes no list of addresses, since a client inside a listed range could forge its own |
| `busy_timeout_ms` above 2147483647 | SQLite holds the timeout in a 32-bit signed integer of milliseconds (about 24 days) |
| `pending_upload_ttl_hours = 0` or `maintenance_interval_secs = 0` | The first would sweep uploads still in flight; the second would run the maintenance pass in a busy loop. `account_delete_grace_days` may be `0`, and a `gc_grace_days` under 30 counts as 30. |
| `encrypt = true` without `key_file`, or `key_file` without `encrypt = true` | Either the database would not be encrypted while the operator believes it is, or there is no key to encrypt it with |
| `key_file` is missing, not 64 hex digits, refused by the [secret-file rule](#secret-files), or inside `data_dir` | It opens the whole database; inside the data dir, every copy of the data dir would carry it |
| `sunrise.db` is encrypted and `encrypt` is off, or `key_file` holds a different key | The relay cannot read it; the log names which (see "Encryption at rest") |
| `sunrise.db` is at a schema version newer than this binary's | A newer release migrated it; writing to it could corrupt what that release relies on (see "Upgrade") |
| `backend = "postgres"` without `postgres_url_file`, without `data_dir`, or beside `encrypt = true`; a `postgres_*` key beside `backend = "sqlite"` | The relay would have no database to reach, blobs in a private temp dir on each node, or an encryption switch that encrypts nothing; a Postgres key on SQLite reads nothing |
| `postgres_url_file` is missing, refused by the [secret-file rule](#secret-files), or not a Postgres URL; the URL asks for `sslmode=require` with no `postgres_ca_file`; the CA file holds no PEM certificate | It holds the database password; TLS with nothing to verify the server against would be TLS in name only |
| The Postgres database is at a schema version newer than this binary's | As for `sunrise.db`: nothing is written to a database a newer release migrated |
| `[push.apns] key_path` is refused by the [secret-file rule](#secret-files), missing, or not a P-256 `.p8` key | It signs pushes for the whole app; a key that cannot sign would fail every push instead of the start |
| `[push.apns] key_id` or `team_id` is not 10 uppercase letters and digits, or `topic` is empty | APNs would refuse every provider token or push |
| `[observability] endpoint` is not an `http://` or `https://` URL with a host, `sample_ratio` is outside `0.0`–`1.0`, or `service_name` is empty | The exporter could not send, or would sample a fraction that is not one |
| `[observability]` names no `endpoint` | The table would turn nothing on |
| `[server] operator_listen` is the `listen` address (the same text, or the same port where the hosts match or either is `0.0.0.0` / `[::]`) | Two listeners cannot hold one socket, and readiness and `/metrics` on the public one is what the separate one exists to avoid |

Unknown keys and unknown tables are **rejected**, not ignored. Writing a
`[tls]` block and having it silently dropped would serve plaintext while the
operator believed otherwise, so the parser names the offending key instead.

### Secret files

`key_file`, `postgres_url_file`, `s3_credentials_file` and `[push.apns]
key_path` hold secrets, and the relay refuses any of them whose permissions
fail one rule. A file passes when:

- only its owner has any permission on it (`600` or `400`), or
- besides that, its group may read it and do nothing else (`640` or `440`), and
  that group is the relay process's effective group or one of its
  supplementary groups.

Anything for others, any group write or execute bit, and group read under a
group the relay is not in are refused, and the error names which bits are
wrong. Symlinks are followed, so the file judged is the one a link names.

The second form is a Kubernetes Secret volume mounted with `fsGroup` and
`defaultMode: 0400` (or `0440`): the kubelet gives each file the pod's
`fsGroup` as its group and makes it group-readable (`0440`), and the
container's process holds that group as a supplementary group, so no
initContainer has to `chmod` it. The volume's default mode, `0644`, is refused:
others could read the file.

### Storage that does not open

A config the server accepts can still name storage it cannot open. That exits
69 (`EX_UNAVAILABLE`), not 78, and logs `srv.start.store_unavailable` with the
reason in `cause`: the fix is the database or the volume, not the config, and a
later start can succeed, so a supervisor may restart it with a backoff.

| `err_code` | Condition |
|---|---|
| `STORE_LOCKED` | Another relay holds `<data_dir>/sunrise.lock` (or an `admin rekey` is running): see "One relay per data dir" |
| `STORE_UNAVAILABLE` | The Postgres database cannot be reached or refused the migration; `data_dir` does not exist or cannot be written; `sunrise.db` cannot be opened or read |

Every other exit before serving is 78 (the table above) or 1 (the listener could
not bind, logged as `srv.start.failed`).

### What the startup line says

`srv.start` names the backends the config resolved to: `storage` is `sqlite`,
`memory` or `postgres`, and `blobs` is `filesystem`, `temporary` or `s3`. With
no `data_dir` the store is `memory` and, unless `[blobs]` names an object
store, the blobs `temporary`: everything is lost when the process exits, and the
server says so once at startup as `srv.start.in_memory` at `warn`.

### One relay per data dir

A relay on SQLite takes an exclusive lock on `<data_dir>/sunrise.lock` before it
opens `sunrise.db`, and holds it until it exits. A second relay on the same data
dir is refused with `STORE_LOCKED`: the live fan-out is per process, so two
relays on one file would each accept writes the other's streams never hear
about. On Kubernetes this is what stops two pods that mounted one
`ReadWriteOnce` volume on the same node. The lock is the operating system's
(`flock`), so it goes with the process however that ends and a crash leaves
nothing stale. The file itself stays; deleting it does not release a lock. A
relay on Postgres takes no lock: its nodes share the database by design.

The `admin` commands run beside a relay and do not take the lock, as "Admin
CLI" explains, except `rekey`, which needs the database to itself: it is
refused while a relay holds the lock, and a relay cannot start while it runs.

### A read-only root filesystem

SQLite keeps its temporary tables and sorts in memory (`temp_store = MEMORY`),
so the relay writes only under `data_dir` and needs no writable `/tmp`.

## Reverse proxy

The relay serves plain HTTP and nothing else, so a public relay always sits
behind a reverse proxy that terminates TLS. Two tested configurations ship in
[`deploy/`](../../deploy/): [`deploy/caddy/Caddyfile`](../../deploy/caddy/Caddyfile)
and [`deploy/nginx/sunrise.conf.template`](../../deploy/nginx/sunrise.conf.template).
The `Deploy test` CI job boots each one unchanged in its official image, in
front of a real relay, and checks every property listed below from client
containers with addresses of their own (`deploy/test/run.py`). The Helm chart's
CI job runs the same checks through a Gateway. Start from one of
them rather than from a blank file.

### 1. Run the relay on loopback

Leave `[server] listen` at its default, `127.0.0.1:8443`, on the same host as
the proxy. Nothing but the proxy can then reach the relay, and loopback is the
only bind on which a single-tenant relay will start. A multi-tenant relay (an
OIDC issuer configured) may bind elsewhere — a private interface the proxy
reaches over a container network, say — but keep it off any public interface:
the proxy is where TLS, the body limit and `/metrics` are handled.

### 2. Tell the relay how many proxies it is behind

```toml
[server]
trusted_proxy_hops = 1   # this proxy, and nothing in front of it
```

The per-address rate limits key on the client's address. Behind a proxy the
socket peer is the proxy, so without this line **every user counts against the
proxy's one bucket**, and the relay's logs see one client. With it, the relay
takes the address that proxy wrote, the last one in `X-Forwarded-For`. Whatever
a client puts in the header itself lands to the left of that one and is never
read, wherever the client connects from. The proxy must write an IP address, with
or without a port: for an entry that names none, such as `unknown`, the relay
falls back to the proxy's own address, and those clients share one bucket.

`X-Forwarded-For` is the only field read. RFC 7239 `Forwarded` is ignored
always: a proxy appends to one field and passes the other through from the
client, so believing both would let a client name its own address through
whichever one its proxy does not write. A proxy that only writes `Forwarded`
therefore cannot be used with this relay.

Count every hop you operate that adds its own entry: a load balancer or CDN in
front of the proxy makes it `2`. The proxy behind it must then *append*, as
nginx does. Caddy replaces the header unless the hop in front of it is in its
`trusted_proxies`, so set that in the Caddyfile. A count that is too low gives
every user one bucket; one that is too high lets a client write the address the
relay reads, so `Checking a deployment` below proves the number.

A count says nothing about who connected, so **only the proxies may reach the
relay's port**. On loopback that holds already; elsewhere it is a firewall or
network-policy rule. Both shipped files also drop a client's own `Forwarded`
header, which the relay ignores anyway, so nothing behind the proxy is handed a
field a client wrote.

### 3. Point the proxy at the relay

**Caddy.** Copy `deploy/caddy/Caddyfile` to `/etc/caddy/Caddyfile` and set
three environment variables for the Caddy service:

```sh
SUNRISE_DOMAIN=relay.example.com
SUNRISE_TLS=admin@example.com     # ACME account email; certificates are automatic
SUNRISE_UPSTREAM=127.0.0.1:8443   # optional; this is the default
SUNRISE_OPERATOR_PORT=9464        # optional; this is the default
```

The Caddyfile checks readiness on the relay's operator listener, so set
`[server] operator_listen = "127.0.0.1:9464"` too: with nothing answering
there, Caddy takes the relay for down and answers `503` for it.

**nginx.** With the official image, mount
`deploy/nginx/sunrise.conf.template` at
`/etc/nginx/templates/sunrise.conf.template` and set `SUNRISE_DOMAIN`,
`SUNRISE_UPSTREAM` and `SUNRISE_TLS_DIR` (the directory holding
`fullchain.pem` and `privkey.pem`, e.g. certbot's
`/etc/letsencrypt/live/relay.example.com`). Elsewhere, substitute the three
names by hand and include the file in your `http {}` block.

### What both configurations do, and why

| Property | Why |
|---|---|
| TLS terminates at the proxy; port 80 only redirects | Bearers never cross a network in plaintext |
| The client address goes upstream in `X-Forwarded-For`; a client's `Forwarded` is dropped | Step 2: the rate limits and the refusal log key on the real client |
| Body limit 2 MiB, the relay's `max_body_bytes` (which covers the 1 MiB blob chunk) | An oversize body is refused at the edge with the same `413` the relay would send. Change both together |
| `/api/v1/sync/events` is unbuffered | Sync events must reach the client as they happen; a buffering proxy holds them until its buffer fills |
| No timeout below an hour on a response in progress, idle connections closed after 5 min | The event stream is quiet between keep-alive comments every 15 s (`api::sync::KEEP_ALIVE_SECS`); a 30 s or 60 s proxy timeout would cut it |
| `/metrics` answers `404` at the proxy | The relay mounts `/metrics` on a loopback bind — exactly the bind behind the proxy — so the proxy is what keeps it private |

Readiness needs no such rule: it is not on the relay's public port. To scrape
metrics, run the scraper on the relay's host against
`http://127.0.0.1:9464/metrics`, never through the proxy.

### Not yet wired

These appear in earlier drafts of this document and are **not implemented**;
the parser will reject them rather than accept them silently:
`[tls]` (terminate TLS at a reverse proxy for now), `[push]` providers other
than `[push.apns]`, `[quotas]`, `[storage] mode` / `sqlite_pool_size` / `postgres_url` /
`s3_*`, `[server] public_url`, and `[auth] oidc_client_secret` /
`admin_emails`. The `doctor` those drafts described is
`sunrise-server admin doctor` (see "Admin CLI"). The scaled deployment's keys
are `[storage] backend`, `postgres_url_file`, `[blobs] backend` and
`s3_credentials_file`, as
[ADR-0062](../11-adr/0062-relay-scale-out-storage-seam.md) §6 decides. All
are built (see "Several nodes over Postgres" and "Blobs on an object store").
The draft names above stay refused.

## Stopping, health and readiness

**Stopping.** `SIGTERM` or `SIGINT` starts a drain, logged as
`srv.stop.draining`:

1. `GET /ready` starts answering `503`, and in the same instant the main
   listener stops accepting and idle connections close. The operator listener
   stays up until the drain ends, so a probe sees the `503` rather than a
   refused connection, but there is no pause before the main one goes. A
   balancer that must stop routing first needs the orchestrator to deregister
   the instance before it sends `SIGTERM` (a Kubernetes `preStop` sleep, for
   one).
2. Every open sync stream is sent a `closed` event with
   `SYNC_NETWORK_UNAVAILABLE`, which clients treat as retryable: they
   reconnect with backoff, to this relay once it is back or to another.
3. Requests already in flight — an ops batch, a blob chunk — get
   `[server] shutdown_grace_secs` (default 25) to finish.
4. The WAL is checkpointed into `sunrise.db`, `srv.stop` is logged with
   `result = "drained"`, and the process exits 0.

Requests still running at the deadline are cut, the WAL is still
checkpointed, `srv.stop` says `result = "timed_out"`, and the exit status is 1. A second signal during the
drain abandons it at once, also with status 1. Give the supervisor a stop
timeout longer than the grace period: Docker's default is 10 s
(`docker run --stop-timeout 30`, or `stop_grace_period: 30s` in Compose);
systemd's `TimeoutStopSec` and Kubernetes' `terminationGracePeriodSeconds`
both default to 30 s, which 25 s fits inside.

**Liveness and readiness.** Two routes on two listeners, both unauthenticated.
Readiness writes to the blob store and queries the database on every call, so
the public listener does not have it; without `[server] operator_listen` it is
not served at all:

| Probe | Answers `200` when | Use it for |
|---|---|---|
| `/api/v1/health`, on `listen` | the process is serving at all | liveness: restart when it fails |
| `/ready`, on `operator_listen` | not draining, the store answers within 2 s, the blob root is writable within 5 s, its filesystem has more than 5% free | readiness: route traffic only while it passes |

A failing readiness check answers `503` with `failed` naming the checks; see
[`api.md`](./api.md) §Health / meta. Do not wire `/ready` as a liveness
probe: a restart does not cure a wedged disk, and a drain is meant to fail it.

**Container health.** `sunrise-server healthcheck` probes the liveness route
on the address `[server] listen` names (a wildcard address is probed on
loopback) and exits 0 when it answers `200`, 1 otherwise; `--deep` probes
readiness on `[server] operator_listen` instead, and fails where that is not
set. The OCI image's `HEALTHCHECK` runs it, so `docker ps` shows
`healthy` with no `curl` in the image. It resolves the config as the server
does, so a config passed only with `--config` on the server's command line is
not seen by the probe: put the path in `$SUNRISE_CONFIG`, or mount the file at
`/etc/sunrise/sunrise.toml`.

## Several nodes over Postgres

`[storage] backend = "postgres"` runs the relay as several identical nodes
behind one load balancer, all on one Postgres database
([ADR-0062](../11-adr/0062-relay-scale-out-storage-seam.md)). Any node serves
any account, and a node can stop at any time without its clients losing an op.
SQLite stays the default; nothing below applies to a single-binary relay.

```toml
[storage]
data_dir          = "/srv/sunrise"        # blobs/ under it, on a mount every node shares
backend           = "postgres"
postgres_url_file = "/etc/sunrise/pg.url" # postgres://sunrise:…@db.internal:5432/sunrise
postgres_ca_file  = "/etc/sunrise/pg-ca.pem"
```

```text
clients ──► load balancer ──► node 1 ─┐
                          ├─► node 2 ─┼─► Postgres (metadata, relay log, sessions, rate cells)
                          └─► node 3 ─┘
                                      └─► shared blob mount (data_dir/blobs)
```

**The connection.** `postgres_url_file` holds one Postgres URL or `key=value`
connection string, password included, so the relay refuses it unless it passes
the [secret-file rule](#secret-files) (`chmod 600`); a config file or the environment is readable
by more than the process. With `postgres_ca_file` every connection is TLS and
the server's certificate must chain to the PEM roots in that file, and to
nothing else: no public CA is trusted by default, because a database
certificate is as often from a private CA. For a database whose certificate
comes from a public CA, point it at the system bundle
(`/etc/ssl/certs/ca-certificates.crt` on Debian). Without the file connections
are plaintext, and a URL asking for `sslmode=require` is refused rather than
quietly downgraded. Each node holds up to 16 pooled connections plus one for
its notice listener and, on the maintenance leader, one more.

**What the nodes share.** Accounts, devices, push tokens, cursors, tombstones,
the blob ledger, the pins, the durable relay log, sync sessions, the pairing
rendezvous and rate limits all live in Postgres:

- A session opened on one node is honoured on every other. Sessions are rows
  keyed by a hash of the id, so neither a read of the table nor a backup of it
  holds an id anyone could present.
- An op batch accepted on any node reaches every stream subscribed to its
  channel on every node: the append notifies `sunrise_relay` when it commits,
  and each node reads the frames it has not published yet out of the shared
  log. Each live event's id is built from its log id, the same number on every
  node (a session on several streams carries one such number per stream), so a
  client whose node stops resumes on another from its `Last-Event-ID` with no
  gap and nothing applied twice.
- A device revoked through one node is shut out by every node at once for new
  requests. A stream the device already holds on another node ends within
  `device_recheck_ms` (30 s by default): that is the bound, and lowering it
  costs one indexed read per open stream per interval.
- Rate limits are one budget per client across the cluster.
- The pairing rendezvous (`/api/v1/pairing/*`) needs no sticky routing: the
  two devices of one pairing may reach different nodes, and the pair-attempt
  and code-lookup limits are the cluster's, not each node's. Sessions are rows
  keyed by a hash of the pair id, which a row holds only until the existing
  device joins, and each is deleted when its 300 s are up.
- The maintenance pass runs on one node at a time: whichever takes the
  maintenance lock for that pass. A node that dies releases it with its
  connection, and the next pass runs on another.

**What stays per node.** These count what one process holds, so a cluster's
ceiling is the per-node value times the node count:

- `[limits] streams` and `open_uploads`.
- Which devices are online, for push: a device streaming on one node can be
  sent a wake-up push by another. It wakes, finds its stream current, and
  sleeps again.
- Fan-out latency: a node times what it delivers from when it hears of a batch,
  as `sunrise_sync_bus_fanout_latency_seconds`. The single-node metric,
  `sunrise_sync_fanout_latency_seconds`, is not observed.

**Blobs** stay on the filesystem under `data_dir/blobs`, which every node must
mount (NFS, a cluster filesystem), or move to an object store every node
reaches (see "Blobs on an object store"), which needs no `data_dir`.

**Migrations.** The database carries its own numbered history in a
`schema_version` table. Every node migrates on start, one at a time under an
advisory lock, so starting several new nodes together applies each step once.
A node refuses a database a newer release migrated and exits 78, as it does
for `sunrise.db`.

**Rolling restart.** Restart one node at a time; each stop is the drain
described in "Stopping, health and readiness":

1. Take the node out of the balancer's rotation, or let its readiness probe
   (`/ready` on the operator listener) fail it out once `SIGTERM` lands.
2. `SIGTERM` it. Its streams end with a retryable `closed`, and their clients
   reconnect through the balancer to another node, which finds the session in
   the shared table and replays from the client's last event id.
3. Start it again, and wait for its readiness probe to pass before the next.

The first node of a newer release to start applies that release's
migrations, and the relay makes no promise that the older nodes still serving
keep working against the newer schema. Upgrade a cluster across a release
that adds a Postgres migration by stopping every node, then starting the new
ones; one that adds none rolls node by node.

**Admin CLI.** `stats`, `gc`, `account` and `device` work against Postgres.
`backup`, `rekey` and the doctor's `quick_check` are SQLite's and say so; back
Postgres up with its own tools (`pg_dump`, or base backups with WAL archiving)
and the blob mount with yours.

**Trying it locally.** A throwaway Postgres in Docker is enough for a
two-node cluster and for the backend's tests:

```sh
docker run -d --name sunrise-pg -e POSTGRES_PASSWORD=sunrise -p 127.0.0.1:5432:5432 postgres:18
SUNRISE_TEST_POSTGRES_URL=postgres://postgres:sunrise@127.0.0.1:5432/postgres \
  cargo test -p sunrise-server --lib store::postgres
docker rm -f sunrise-pg
```

Without `SUNRISE_TEST_POSTGRES_URL` those tests print why they did nothing and
pass; CI's `postgres` job runs them on every push to `master`.

## Blobs on an object store

`[blobs] backend = "s3"` keeps attachment ciphertext in one bucket of an
S3-compatible object store (AWS S3, MinIO, and others that speak path-style
requests and Signature Version 4) instead of under `data_dir/blobs`
([ADR-0062](../11-adr/0062-relay-scale-out-storage-seam.md) §7). The
filesystem stays the default.

```toml
[blobs]
backend             = "s3"
s3_endpoint         = "https://s3.us-east-1.amazonaws.com" # scheme, host, port; nothing after
s3_bucket           = "sunrise-blobs"                       # created beforehand
s3_region           = "us-east-1"                           # MinIO's default too
s3_credentials_file = "/etc/sunrise/s3.toml"
# s3_ca_file        = "/etc/sunrise/s3-ca.pem"              # optional: a private CA, https:// only
```

`s3_credentials_file` is TOML holding `access_key_id` and `secret_access_key`,
and the relay refuses it unless it passes the
[secret-file rule](#secret-files) (`chmod 600`), for the reason
`postgres_url_file` is. The key pair needs `GetObject`,
`PutObject`, `DeleteObject` and `ListBucket` on the bucket, nothing else. The
relay writes under `blobs/` and its readiness probe under `probes/`; give it a
bucket of its own. Over `https://` the store's certificate is verified
against the public web roots, or, where `s3_ca_file` names PEM certificates,
against those alone, as `postgres_ca_file` does for the database: a
self-hosted store behind a private CA. `http://` endpoints are accepted for a
store on a private network: what crosses it is ciphertext, and the signature
never carries the secret.

Each chunk is one object of at most 1 MiB, so no multipart upload is ever
started. Finalize re-reads and re-hashes every chunk and writes the manifest
last, as on the filesystem; the maintenance pass sweeps abandoned uploads,
orphaned account trees and collected blobs in the bucket. `admin backup`
copies the committed blobs into the backup's `blobs/` in the filesystem
layout, so a backup restores onto either backend. The readiness probe writes,
reads back and removes one object; there is no free-space check.

**Trying it locally.** A throwaway MinIO runs the backend's tests:

```sh
docker run -d --name sunrise-minio -p 127.0.0.1:9000:9000 alpine/minio:RELEASE.2025-10-15T17-29-55Z
SUNRISE_TEST_S3_ENDPOINT=http://127.0.0.1:9000 cargo test -p sunrise-server --lib blob::s3
docker rm -f sunrise-minio
```

Without `SUNRISE_TEST_S3_ENDPOINT` the store tests print why they did nothing
and pass; CI's `s3` job runs them on every push to `master`.

## Operator surfaces

| Surface | Purpose | Built |
|---|---|---|
| `/api/v1/health` (the main listener) | Liveness | yes — see "Stopping, health and readiness" |
| `/ready` (the `[server] operator_listen` listener) | Readiness | yes — on that listener only |
| `sunrise-server admin <cmd>` (a shell on the host) | Doctor, stats, manual GC, account and device actions, backup | yes — see "Admin CLI" |
| `/api/v1/admin/*` | The same over HTTP | **no — nothing under `/api/v1/admin/` is routed**; the CLI is the admin surface |
| Prometheus `/metrics` | Aggregate metrics (no per-account labels with PII) | yes, at the router root — **mounted only on a loopback bind**, and on the `[server] operator_listen` listener when one is set |
| Logs (stderr) | Structured NDJSON; never contains content; never contains push tokens | yes (`sunrise_log::init_stderr`) |

**`/metrics` and any admin surface MUST be reachable on loopback only, or behind
operator authentication.** `build_service` enforces it through
`api::operator_surface` (`crates/sunrise-server/src/api/mod.rs`): the metrics
route is mounted only when `bind` is a loopback address, and a non-loopback bind
logs `srv.start.metrics_withheld` and serves `404` there instead. Read those two
symbols rather than the constructor alone — the check is in
`operator_surface`, and `build_service` is where it is wired in. A relay behind
the shipped proxy configurations binds loopback, so it *does* mount `/metrics`;
the proxy answers `404` for it, and scraping happens on the host (see "Reverse
proxy").

**The operator listener.** `[server] operator_listen` (see "Config") opens a
second one (`api::operator_router`, served by `serve_operator_until`) that
mounts `/ready` and `/metrics` and nothing else, so it answers `404` for the API
and the API port answers `404` for readiness. It carries no authentication: on
one host bind it to loopback, `127.0.0.1:9464`. A Kubernetes pod cannot, so
there it binds every interface. On Kubernetes, declare it as its own named
container port that no HTTPRoute reaches, and let only the scraper's network
policy admit traffic to it.

Logs go to **stderr**, not stdout: `main.rs` installs `sunrise_log::init_stderr()`
as its first statement, tuned by `SUNRISE_LOG` and `SUNRISE_LOG_FORMAT`.

## Alerts and dashboard

The rules and the dashboard are plain files that work without the chart:

- **Alert rules:**
  [`alerts.yaml`](../../deploy/helm/sunrise-server/files/alerts.yaml), a
  Prometheus rule file. [`metrics.md`](./metrics.md) §Alerts says what each one
  means.
- **Dashboard:**
  [`dashboard.json`](../../deploy/helm/sunrise-server/files/dashboard.json), for
  Grafana 11 or newer. It asks for the data source and the job.

With the relay's operator listener on the same host as Prometheus, copy the rule
file to `/etc/prometheus/sunrise-alerts.yaml` and add to `prometheus.yml`:

```yaml
rule_files:
  - /etc/prometheus/sunrise-alerts.yaml
scrape_configs:
  - job_name: sunrise
    static_configs:
      - targets: ["127.0.0.1:9464"]   # [server] operator_listen
```

`promtool check config /etc/prometheus/prometheus.yml` reports `13 rules found`
in that file, and after a reload the `sunrise` target is `UP`. In Grafana, take
**Dashboards > New > Import** and upload `dashboard.json`.

Nothing here sends a notification: route the alerts with your own Alertmanager,
on the `severity` label (`critical` or `warning`).

## Admin CLI

```sh
sunrise-server admin [-c <path>] [--json] <command>
```

| Command | Does |
|---|---|
| `doctor` | The checks in "Testing the install" below; exits 1 if any fails |
| `stats` | Accounts (and how many are pending deletion), devices, push tokens, relay frames and bytes, tombstones, blob files and bytes, pending uploads |
| `gc --dry-run` / `gc --now` | Report, or run, one maintenance pass: erase deleted accounts past their grace period, collect tombstoned blobs, sweep abandoned uploads |
| `account list` / `account show <id>` | Account ids, creation and deletion times, device and tombstone counts |
| `account delete <id>` | Mark the account for deletion, as `DELETE /api/v1/accounts/me` does |
| `account delete <id> --immediately` | Erase it now: rows, relay log and blob trees |
| `device revoke <device_id>` | Revoke a device row, as `DELETE /api/v1/devices/<id>` does |
| `backup <dest_dir>` | Write `<dest_dir>/sunrise.db` through SQLite's online backup API (one consistent instant, under the database's own key, while the relay keeps writing) and copy `blobs/` beside it, manifests last |
| `rekey <new_key_file>` | Re-encrypt the database under the key in `new_key_file`, with the relay stopped (see "Encryption at rest"); refused while a relay holds `sunrise.lock` |

`--json` prints one JSON document; without it the same fields print as indented
`key: value` lines. Output names account and device ids and never an email or an
OIDC subject. Exit status: 0 done, 1 the command failed, 2 a usage error, 69
storage that did not open (as for the server, "Storage that does not open"), 78
a config that does not resolve or names no `[storage] data_dir`.

**It works on the data dir directly, not through the server.** It resolves the
config as the server does (`-c`, `$SUNRISE_CONFIG`, then the implicit paths)
and opens `sunrise.db` itself. No admin listener exists to expose, authenticate
or forget about, and the surface is reachable only by someone with a shell on
the host and read access to the data dir. It is safe beside a running relay:
the database is in WAL mode, every write is one short transaction, and each
process waits out the other's lock for `busy_timeout_ms`. That is why these
commands do not take `sunrise.lock`, which keeps out a second relay rather than
an operator; `rekey` alone takes it. The one thing a CLI
erasure cannot reach is the running server's memory. That is the retained ring
of the erased account's channels and its open streams. No client can address
either again, and both go at the server's next restart.

Run the `admin` of the release the server runs. Opening the store migrates it,
exactly as starting the server does, so a newer binary's `admin` upgrades the
schema under an older running server. The older server then refuses that file
at its next start (see "Upgrade").

The serving binary runs the same maintenance pass itself at startup and every
`maintenance_interval_secs`, so `gc --now` is for when an operator wants it
sooner.

## Encryption at rest

With `[storage] encrypt = true`, `sunrise.db` is SQLCipher-encrypted as a whole
under the 32-byte key in `key_file`
([ADR-0060](../11-adr/0060-relay-database-encryption-at-rest.md)). Without it
the file is plain SQLite, readable by anyone who can read the data dir, and it
holds account emails, OIDC subjects, device nicknames and push tokens (see
[`relay-and-blob-storage.md`](./relay-and-blob-storage.md)). It is off by
default, because the relay will not invent a key; turn it on for any
deployment that holds real accounts.

**Setting it up.** Create the key outside the data dir, readable by the user
the relay runs as and nobody else, then name it:

```sh
install -d -m 700 /etc/sunrise
openssl rand -hex 32 > /etc/sunrise/db.key
chmod 600 /etc/sunrise/db.key
```

**Back the key up apart from the data dir.** It is the only way into the
database and into every backup of it: lose it and both are unreadable. Keep it
in a password manager or a secrets store, never beside a backup.

**Turning it on for an existing install** is a one-way migration, run by the
first process that opens the database under the key (the relay, or any `admin`
command). It needs the file to itself: stop the relay, set the two keys, start
it. The relay exports every row into an encrypted file, keeps the original as
`sunrise.db.pre-encryption`, renames the encrypted file into place, and logs
`srv.store.encrypted`. A crash before the rename leaves the plaintext database,
and the next start retries. `admin doctor` fails its `encryption` check while
`sunrise.db.pre-encryption` exists: once the relay runs on the encrypted
database, delete it, and any backup that contains it. There is no way back to
plaintext.

**Rotating the key:**

1. Stop the relay.
2. Write the new key file: `openssl rand -hex 32 > /etc/sunrise/db.key.next`,
   then `chmod 600` it.
3. `sunrise-server admin rekey /etc/sunrise/db.key.next`. It refuses while any
   other process has the database open, and leaves the old key working if it
   fails.
4. Point `key_file` at the new file (or move it over the old one), and start.
5. Keep the old key for as long as you keep backups taken before the rotation:
   they are still under it.

## Backup

- **Online, the default:** `sunrise-server admin backup <dest_dir>` while the
  relay runs. The database is copied with SQLite's online backup API in one
  pass over a single snapshot, so the copy is one committed instant, and the
  relay's writes carry on throughout; the WAL grows by what is written during
  the copy and shrinks at the next checkpoint. An encrypted database is copied
  under the same key, so the backup is ciphertext and needs the same
  `key_file` to open. The blob tree is copied after the database, manifests
  last, so every blob in the backup is whole; a blob finalized after the
  database copy is left out, which is safe because no op in that copy names
  it.
- **What it leaves behind.** A backup that finishes records its time and
  duration in the live database, and the relay exposes both
  (`sunrise_backup_last_success_timestamp_seconds`). `"recorded": false` in the
  output means the backup is whole and that record could not be written.
- **Scheduled:** run the same command from a systemd timer or cron, into a new
  directory each time, and ship the directories off-host. For an encrypted
  install this is the continuous option: what leaves the host is ciphertext,
  and the key stays behind.
- **Continuous replication with Litestream**, for a plaintext install only.
  Litestream ships the WAL as it is written, and recovers to within seconds.
  Point it at `<data_dir>/sunrise.db`, keep `blobs/` on its own backup, and
  expect its `_litestream_seq` and `_litestream_lock` tables in the file,
  which the relay ignores. Litestream opens the database through its own
  SQLite build, which has no SQLCipher codec, so it cannot read an encrypted
  install; use the scheduled backup there.
- **Offline:** stop, `tar czf` the data dir, start. Or use a snapshot-aware
  filesystem (ZFS, Btrfs). The op log lives inside `sunrise.db`, so that one
  file plus `blobs/` is the entire server state. The database runs in WAL mode,
  so while the server runs its recent writes are in `sunrise.db-wal` beside it:
  a copy of `sunrise.db` alone, taken from a running server, can be missing
  them. A stop by `SIGTERM` checkpoints the WAL into `sunrise.db` once its
  drain ends; a snapshot must take the whole directory at one instant, which
  ZFS and Btrfs snapshots do.
- **What is in a backup.** Without encryption, everything the relay database
  holds, in plaintext: treat the backup accordingly. With it, ciphertext.
  Neither carries the key file or the APNs key, which are config.
- Several nodes over Postgres: Postgres's own backup tooling for the database,
  and yours for the shared blob mount. `admin backup` copies a SQLite database
  only.

### Restore

1. Stop the relay.
2. Move the data dir aside (keep it until the restore is verified).
3. Copy the backup's `sunrise.db` and `blobs/` into a fresh data dir, owned by
   the user the relay runs as. Leave out any `sunrise.db-wal` and
   `sunrise.db-shm`: an `admin backup` has none, and a stale one beside a
   restored file is not its WAL.
4. Keep `[storage] key_file` naming the key the backup was taken under, if it
   is encrypted.
5. Start the relay, and run `sunrise-server admin doctor`.

Clients whose cursors the backup covers resume from them with no gap. What
the relay accepted after the backup was taken is not in it. The changes among it
come back as each device connects: a device compares what the relay holds with
what it has seen, and sends again what is lost
([ADR-0086](../11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md)). That
needs a version of Sunrise that does this on the device, and a device that still
has them.

- **Device revocations** from that interval are told again by the first device that
  connects and knows of them. Until then the relay serves the revoked device again.
  In that time it can download what the relay stores, which is encrypted, and upload
  changes of its own. It can also revoke every one of your good devices, and it is then
  recorded as the only device that can undo that.
  **Have a device you trust ready, and open Sunrise on it as soon as the relay is up.**
  If you have none left that was online after the revocation, revoke the device again.
  Do so too if the relay's log says `srv.device.revocation_behind` for more than a few
  minutes: the device that connected had not read enough to be believed.
- **A revocation taken back** in that interval is taken back again when the device
  that did so connects. No other device can do it. If that one is lost, or is revoked
  itself, the device it let back in may stay refused until you pair it again.
- **Attached files** from that interval are uploaded again by a device that has them:
  within minutes, or within a day where the relay lost files and no changes. A file
  larger than 10 MB is on the device it was attached on and on those where somebody
  downloaded it. Until it is back, opening it elsewhere says that the server does not
  have it.

## Upgrade

- Stop, back up (above), replace binary, start. The new binary migrates
  `sunrise.db` forward on its first start, logging one `srv.store.migrated`
  line per step applied.
- The schema is versioned. `sunrise.db` records its version in SQLite's
  `PRAGMA user_version`, and each release carries a numbered, append-only list
  of migrations (`crates/sunrise-server/src/store/migrations/mod.rs`). Each one
  runs in its own transaction together with its version stamp, so an upgrade
  interrupted by a crash or a power cut resumes from the last completed step on
  the next start. A database written before versioning existed is at version 0
  and adopts the history unchanged: migration 0001 is the schema those releases
  created, and creates nothing on a file that already has it.
- **Downgrade is refused, not attempted.** A binary started against a database
  a newer release migrated logs `srv.start.refused` naming both versions and
  exits 78 without writing a byte to the file. Run the newer binary again, or
  restore the backup taken before the upgrade.
- On every start the server also runs SQLite's `PRAGMA quick_check`, stopped
  after 10 s, and logs `srv.store.quick_check`. A result other than `ok` does
  not stop the server; it is the signal to restore a backup.
- A relay running as several nodes over Postgres restarts node by node, and
  upgrades that way across a release that adds no Postgres migration; see
  "Several nodes over Postgres" §Rolling restart.

## Checking a deployment

Run these once after an install, and again after changing the proxy, the
Gateway or `trusted_proxy_hops`. Each has one expected answer; a different one
is a fault to fix before anyone else uses the relay. On Kubernetes, run the
`admin` commands with `kubectl -n sunrise exec deployment/sunrise-server --`,
read the log with `kubectl -n sunrise logs deployment/sunrise-server`, and reach
the operator listener with `kubectl -n sunrise port-forward
deployment/sunrise-server 9464`.

Steps 2 to 7 run on a machine **outside** the relay's host and network, because
they check what a stranger sees:

```sh
R=https://relay.example.com     # your server URL
```

1. **The install is sound.** On the relay's host:

   ```sh
   sunrise-server admin doctor
   ```

   The last line is `ok: true`. No check says `fail`; `encryption`, `push` and
   `tls` may say `skipped`, and `encryption` should not once the database holds
   real accounts.

2. **The relay answers through the proxy.**

   ```sh
   curl -s $R/api/v1/health
   ```

   `{"status":"ok"}`, with no certificate error.

3. **Clients are told the right issuer.**

   ```sh
   curl -s $R/api/v1/meta
   ```

   `oidc_issuer` and `oidc_client_id` are yours, and `device_binding_required`
   is `true`.

4. **Nothing private is public.**

   ```sh
   for p in metrics ready; do curl -s -o /dev/null -w "$p %{http_code}\n" $R/$p; done
   ```

   `metrics 404` and `ready 404`. Then try the relay's own ports past the
   proxy, with the host's name or address:

   ```sh
   curl -m 5 http://relay.example.com:8443/api/v1/health
   curl -m 5 http://relay.example.com:9464/ready
   ```

   Both fail to connect. An answer from the first means anyone can write
   `X-Forwarded-For` themselves, and step 5 cannot be trusted.

5. **The relay sees each client's own address, and a forged one changes
   nothing.** This spends the `meta` limit of your address, 60 a minute by
   default, while claiming a new address each time:

   ```sh
   for i in $(seq 1 70); do
     curl -s -o /dev/null -w '%{http_code}\n' -H "X-Forwarded-For: 203.0.113.$i" $R/api/v1/meta
   done | sort | uniq -c
   ```

   About `60 200` and `10 429`. Seventy `200`s mean the forged addresses were
   believed: `trusted_proxy_hops` is too high. Now find the refusals in the
   relay's log:

   ```sh
   grep srv.ratelimit.rejected relay.log | tail -n 1
   ```

   `client_net` is the network of the machine you ran this on: its public IPv4
   address with the last number as `0/24`, or the first three groups of its IPv6
   address as a `/48`. If it is the proxy's or a load
   balancer's, `trusted_proxy_hops` is too low and every user shares one limit.
   At once, from a second network (a phone's hotspot), `curl -s -o /dev/null -w
   '%{http_code}\n' $R/api/v1/meta` still says `200`.

6. **An oversize body is refused.**

   ```sh
   head -c 3000000 /dev/zero | curl -s -o /dev/null -w '%{http_code}\n' --data-binary @- $R/api/v1/sync/ops
   ```

   `413`.

7. **The event stream stays open.** Sign in from an app and leave it open for
   two minutes, then read the relay's log:

   ```sh
   grep srv.sync.stream_ relay.log | tail -n 1
   ```

   It is the `srv.sync.stream_open` from when you opened the app, with no
   `srv.sync.stream_closed` after it. Streams that open and close every 30 or 60 seconds mean a
   timeout in the proxy or in front of it. A task added on a second device shows
   on this one within a second; one that arrives late, in a batch with others,
   means a proxy is buffering the stream.

8. **Readiness and metrics answer the operator.** On the relay's host:

   ```sh
   curl -s http://127.0.0.1:9464/ready
   curl -s http://127.0.0.1:9464/metrics | grep sunrise_build_info
   ```

   `{"status":"ok","checks":{"accepting":true,"store":true,"blob_root":true,"disk":true}}`,
   and one line with the version you installed.

9. **A backup works, and the relay knows.** Run your scheduled backup once
   (`sunrise-server admin backup <new directory>`, or the CronJob as in
   "Backups on Kubernetes"):

   ```sh
   curl -s http://127.0.0.1:9464/metrics | grep sunrise_backup_last_success_timestamp_seconds
   date +%s
   ```

   The command prints `recorded: true`, and the two times are close. Then
   restore it somewhere, once, before you need to ("Restore"). On Postgres there
   is no such line; check your own backup tool instead.

10. **The alerts are loaded.** In Prometheus, **Alerts** lists the
    `sunrise-server` group with thirteen rules and none firing, and **Targets**
    shows the relay `UP`.

## Testing the install

`sunrise-server admin doctor` runs the checks that apply to a single-binary
SQLite relay, reports each as `ok`, `fail` or `skipped` with a reason, and exits
1 if any failed:

| Check | What it does |
|---|---|
| `config` | Validates the config against every refusal in "Refusals" above |
| `database` | `PRAGMA quick_check` on `sunrise.db` (opening it also refuses a newer schema) |
| `storage` | Writes 10 MiB under the data dir, fsyncs, reads it back byte-for-byte, and deletes it |
| `blob_root` | The blob root is writable |
| `push` | `[push.apns]` is configured, and its key loaded and signs; `skipped` without `[push]` |
| `protocol` | The wire, document-schema and crypto-suite versions this binary speaks |
| `free_space` | The filesystem holding the blob root has more than 5% of its blocks available, the same reading as readiness's `disk`; `skipped` where there is no local filesystem to read |
| `tls` | Always `skipped`: the relay serves plain HTTP behind the reverse proxy |

Two checks earlier drafts listed are not here. Postgres `fsync = on` has no
Postgres to ask. A synthetic op round-trip needs a client that seals
envelopes, and the server deliberately has no `sunrise-crypto` dependency. Log
retention is the log collector's, since the relay writes to stderr and keeps
nothing.

## Troubleshooting

The relay logs NDJSON to stderr (`docker logs sunrise`, `kubectl -n sunrise
logs deployment/sunrise-server`), and a start that fails says why in one line
before it exits. [`log-events.md`](../10-cross-cutting/log-events.md) lists
every event.

**By exit code**, for a process that stopped (Kubernetes shows it as the
container's last exit code, and as `CrashLoopBackOff` once it repeats):

| Exit | Logged as | Means | Look at |
|---|---|---|---|
| `0` | `srv.stop`, `result = "drained"` | A clean stop after `SIGTERM` | Nothing |
| `1` | `srv.start.failed` | The listener (or `operator_listen`) could not bind: the port is taken | `bind` and `cause` in the line; another process on the port, or `operator_listen` on the `listen` port |
| `1` | `srv.stop`, `result = "timed_out"`; `srv.stop.failed` | The drain outlasted `shutdown_grace_secs`, or a second signal cut it | A stop timeout longer than the grace ("Stopping, health and readiness") |
| `69` | `srv.start.store_unavailable`, `err_code = STORE_LOCKED` | Another relay, or an `admin rekey`, holds `<data_dir>/sunrise.lock` | A second container or pod on the same volume ("One relay per data dir"); on the chart, a stuck old pod |
| `69` | `srv.start.store_unavailable`, `err_code = STORE_UNAVAILABLE` | Postgres unreachable or refused the migration; `data_dir` missing or not writable by uid `10001`; `sunrise.db` unreadable | `cause`; the volume's ownership (`fsGroup` on Kubernetes, `chown 10001` on a bind mount) |
| `78` | `srv.start.refused` | The config could not be read, parsed or accepted: an unknown key, a [refusal](#refusals), a secret file failing the [secret-file rule](#secret-files), a database a newer release migrated | The message names the key, the bits, or both schema versions |
| `137` | nothing | `SIGKILL`: the stop timeout ran out before the drain, or the memory limit | `--stop-timeout 30`; on Kubernetes, `OOMKilled` in `kubectl describe pod` |

**By log event**, for a relay that runs and still misbehaves. The relay logs
no event of its own for a refused bearer: a refusal shows as the `srv.req.end`
record's status, which logs at `debug` below a `5xx` (raise `SUNRISE_LOG` to
see it), and as `sunrise_auth_verify_total` on `/metrics`:

| Event | Means | Fix |
|---|---|---|
| `srv.start.in_memory` | No `data_dir`: everything is lost when the process exits | Set `[storage] data_dir` (the chart always does) |
| `srv.start.single_tenant` | No issuer configured: one shared account, loopback only | Set `oidc_issuer` and `oidc_client_id` |
| `srv.req.end`, `status = 401`, with `sunrise_auth_verify_total{result="rejected",reason="invalid"}` rising | A bearer failed its signature, issuer or audience check; the client gets `AUTH_TOKEN_INVALID` | Zitadel's token type is JWT, not opaque; `oidc_issuer` matches the token's `iss` exactly; `oidc_client_id` is the application's Client ID |
| `srv.req.end`, `status = 401`, with `sunrise_auth_verify_total{result="rejected",reason="expired"}` rising | The access token's `exp` passed, and the client should refresh. A REST call still gets `AUTH_TOKEN_INVALID`; only the sync event stream closes with `AUTH_TOKEN_EXPIRED` | Persistent: the application lacks the Refresh Token grant, or the host's clock is off |
| `srv.req.end`, `status = 401`, with `sunrise_auth_verify_total{result="rejected",reason="missing"}` rising | Requests arrive with no bearer at all | A proxy or route stripping the `Authorization` header |
| `srv.req.end`, `status = 403`, while `sunrise_auth_verify_total{result="ok"}` rises | A new subject signed in with `allow_signup = false`; the client gets `AUTH_SIGNUP_DISABLED` | Turn signup on until everyone has an account |
| `srv.auth.idp_unavailable` | The issuer's discovery document or keys could not be fetched and no cached key answers; requests get `503` | Egress to the issuer over HTTPS; on the chart, a network policy that lets the pod out |
| `srv.auth.jwks_stale` | A key refresh failed and the last good keys still serve, for an hour past their lifetime | The same egress, before the hour runs out |
| `srv.auth.step_up_required` | Recovering the account key wanted a fresher or stronger sign-in; `reason` says which claim | Sign in again; `auth_time_missing` or `acr_missing` means the issuer does not send it ([#1379](https://github.com/justin13888/Sunrise/issues/1379)) |
| `srv.start.metrics_withheld` | `/metrics` is not served on a non-loopback `listen` | Expected; set `operator_listen` to scrape ("Operator surfaces") |
| `srv.store.quick_check` other than `ok` | The startup integrity check found problems | Restore a backup ("Restore") |
| `srv.store.wal_unavailable` | The volume has no shared memory for WAL, typical of network filesystems | Put SQLite on a local block volume |
| `srv.store.failed` | A database or blob call failed on a request, which got a retryable `503` | `cause`; the database's or bucket's health |

Every user sharing one rate limit (`429`s for all at once) means
`trusted_proxy_hops` is lower than the number of proxies in front of the relay:
see "Reverse proxy" step 2, or "Gateway API on Cilium". A sync stream that drops
every 30 to 60 s means a proxy or route timeout on `/api/v1/sync/events`.

## What self-hosters give up vs managed cloud

| Feature | Managed | Self-host |
|---|---|---|
| Push reliability | High (Sunrise-operated APNs/FCM) | Operator-managed; optional. APNs only, with the operator's own `.p8` key, so it wakes only an app build whose bundle id is the configured `topic`; FCM and Web Push are not built — see [`push-notifications.md`](./push-notifications.md). |
| Cross-server sharing | n/a (same-server only) | n/a |
| Capacity scaling | Auto | Operator-driven |
| Backups | Sunrise-managed | Operator-managed |

Functional features (E2EE, sync, multi-client, sharing within the same server) are **identical**. Sharing is not implemented on either (see [`api.md`](./api.md) §Sharing).

## Calendar OAuth clients

A self-hosted relay needs no Google or Microsoft registration, and
`sunrise.toml` has no setting for one. Each device authorizes against the
calendar provider itself and keeps its token in its own keychain; the relay
only carries the sealed account configuration and events
([ADR-0049](../11-adr/0049-calendar-integrations-per-device-oauth.md)). An
official app build connects Google and Microsoft the same way whichever relay
it syncs through.

The OAuth client ids are inputs to the **app** build. Building the apps from
source with your own registrations, for example under your own bundle id, is
described in [`google-calendar.md`](../09-integrations/google-calendar.md)
§Client registration and
[`microsoft-graph.md`](../09-integrations/microsoft-graph.md) §App
registration.

## Migrations between topologies

**Not implemented.** There is no managed cloud to migrate from, and step 3's
"re-pair against a new server, uploading its full op log" has no client
implementation. The intended flow:

A managed-cloud user can move to self-host:

1. Spin up self-host.
2. Add the new server URL to a trusted device's settings.
3. The device "re-pairs" against the new server, uploading its full op log.
4. Other devices update their server URL setting; they re-sync.
5. Cancel managed account; managed server purges data.

The user's identity and data are unchanged (clients are authoritative).
