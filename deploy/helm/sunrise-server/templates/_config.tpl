{{/*
`sunrise.toml`, rendered from the values. Every path below is one this chart
mounts: the data volume at /var/lib/sunrise, the Secret at
/etc/sunrise/secrets. Strings go through `toJson`, whose escapes are valid in a
TOML basic string, so no value can break out of its quotes.
*/}}
{{- define "sunrise-server.config" -}}
{{- $v := .Values -}}
# Rendered by the sunrise-server Helm chart. Edit the release's values, not
# this file.

[server]
# Every interface of the pod: the Gateway and the kubelet reach it on the pod
# IP. Accepted because an OIDC issuer is configured below.
listen = "0.0.0.0:8443"
trusted_proxies = {{ $v.server.trustedProxies | toJson }}
shutdown_grace_secs = {{ int $v.server.shutdownGraceSecs }}
{{- with $v.server.allowedOrigins }}
allowed_origins = {{ . | toJson }}
{{- end }}

[auth]
oidc_issuer = {{ $v.oidc.issuer | toJson }}
oidc_client_id = {{ $v.oidc.clientId | toJson }}
allow_signup = {{ $v.oidc.allowSignup }}
{{- if not (kindIs "invalid" $v.oidc.requireDeviceSig) }}
require_device_sig = {{ $v.oidc.requireDeviceSig }}
{{- end }}

[storage]
{{- if eq $v.storage.mode "sqlite" }}
# The data volume. The image's working directory is this same path, which is
# why the relay is started with `--config`: a `sunrise.toml` written into the
# volume can never take this file's place.
data_dir = "/var/lib/sunrise"
{{- if $v.storage.sqlite.encryption.enabled }}
encrypt = true
key_file = "/etc/sunrise/secrets/db.key"
{{- end }}
{{- else }}
backend = "postgres"
postgres_url_file = "/etc/sunrise/secrets/postgres.url"
{{- if $v.storage.postgres.tls }}
postgres_ca_file = "/etc/sunrise/secrets/postgres-ca.pem"
{{- end }}

[blobs]
backend = "s3"
s3_endpoint = {{ $v.storage.s3.endpoint | toJson }}
s3_bucket = {{ $v.storage.s3.bucket | toJson }}
s3_region = {{ $v.storage.s3.region | toJson }}
s3_credentials_file = "/etc/sunrise/secrets/s3.toml"
{{- if $v.storage.s3.tls }}
s3_ca_file = "/etc/sunrise/secrets/s3-ca.pem"
{{- end }}
{{- end }}
{{- with $v.limits }}

[limits]
{{- range $key, $value := . }}
{{ $key }} = {{ $value | toJson }}
{{- end }}
{{- end }}
{{- if $v.push.apns.enabled }}

[push.apns]
key_path = "/etc/sunrise/secrets/apns.p8"
key_id = {{ $v.push.apns.keyId | toJson }}
team_id = {{ $v.push.apns.teamId | toJson }}
topic = {{ $v.push.apns.topic | toJson }}
environment = {{ $v.push.apns.environment | toJson }}
{{- end }}
{{- if or $v.metrics.enabled $v.tracing.endpoint }}

[observability]
{{- if $v.metrics.enabled }}
metrics_listen = {{ printf "0.0.0.0:%d" (int $v.metrics.port) | toJson }}
{{- end }}
{{- if $v.tracing.endpoint }}
endpoint = {{ $v.tracing.endpoint | toJson }}
sample_ratio = {{ $v.tracing.sampleRatio | toJson }}
{{- with $v.tracing.deployment }}
deployment = {{ . | toJson }}
{{- end }}
{{- end }}
{{- end }}
{{- end }}
