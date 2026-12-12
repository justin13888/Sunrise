{{/*
Names and labels, in the shape `helm create` gives them.
*/}}
{{- define "sunrise-server.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "sunrise-server.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{- define "sunrise-server.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "sunrise-server.labels" -}}
helm.sh/chart: {{ include "sunrise-server.chart" . }}
app.kubernetes.io/name: {{ include "sunrise-server.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/*
The relay's pods. `component: server` keeps the backup job's pods out of the
Service, the network policy and the backup job's own node affinity.
*/}}
{{- define "sunrise-server.selectorLabels" -}}
app.kubernetes.io/name: {{ include "sunrise-server.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/component: server
{{- end }}

{{- define "sunrise-server.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "sunrise-server.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{- define "sunrise-server.image" -}}
{{- if .Values.image.digest }}
{{- printf "%s@%s" .Values.image.repository .Values.image.digest }}
{{- else }}
{{- printf "%s:%s" .Values.image.repository (default .Chart.AppVersion .Values.image.tag) }}
{{- end }}
{{- end }}

{{- define "sunrise-server.sqlite" -}}
{{- if eq .Values.storage.mode "sqlite" }}true{{ end }}
{{- end }}

{{- define "sunrise-server.secretName" -}}
{{- default (printf "%s-secrets" (include "sunrise-server.fullname" .)) .Values.secrets.existingSecret }}
{{- end }}

{{- define "sunrise-server.dataClaim" -}}
{{- default (printf "%s-data" (include "sunrise-server.fullname" .)) .Values.storage.sqlite.persistence.existingClaim }}
{{- end }}

{{- define "sunrise-server.backupClaim" -}}
{{- default (printf "%s-backup" (include "sunrise-server.fullname" .)) .Values.backup.persistence.existingClaim }}
{{- end }}

{{/*
The secret files the rendered config names, one per line: the keys the Secret
must hold. Whatever writes the Secret, the chart or the operator, these are the
names the relay opens.
*/}}
{{- define "sunrise-server.secretKeys" -}}
{{- $v := .Values }}
{{- $keys := list }}
{{- if and (eq $v.storage.mode "sqlite") $v.storage.sqlite.encryption.enabled }}
{{- $keys = append $keys "db.key" }}
{{- end }}
{{- if eq $v.storage.mode "postgres" }}
{{- $keys = append $keys "postgres.url" }}
{{- $keys = append $keys "s3.toml" }}
{{- if $v.storage.postgres.tls }}{{ $keys = append $keys "postgres-ca.pem" }}{{ end }}
{{- if $v.storage.s3.tls }}{{ $keys = append $keys "s3-ca.pem" }}{{ end }}
{{- end }}
{{- if $v.push.apns.enabled }}
{{- $keys = append $keys "apns.p8" }}
{{- end }}
{{- join "\n" $keys }}
{{- end }}

{{/*
Whether the pod mounts a Secret at all.
*/}}
{{- define "sunrise-server.hasSecrets" -}}
{{- if trim (include "sunrise-server.secretKeys" .) }}true{{ end }}
{{- end }}

{{/*
The pod-level security context every pod of this chart runs under: the
image's own uid and gid (10001), and the Secret volume's files grouped to it.
*/}}
{{- define "sunrise-server.podSecurityContext" -}}
runAsNonRoot: true
runAsUser: 10001
runAsGroup: 10001
fsGroup: 10001
fsGroupChangePolicy: OnRootMismatch
seccompProfile:
  type: RuntimeDefault
{{- end }}

{{- define "sunrise-server.containerSecurityContext" -}}
allowPrivilegeEscalation: false
readOnlyRootFilesystem: true
capabilities:
  drop:
    - ALL
{{- end }}

{{/*
The volumes the config names, shared by the relay and the backup job.
*/}}
{{- define "sunrise-server.configVolumes" -}}
- name: config
  configMap:
    name: {{ include "sunrise-server.fullname" . }}
- name: tmp
  emptyDir: {}
{{- if include "sunrise-server.hasSecrets" . }}
- name: secrets
  secret:
    secretName: {{ include "sunrise-server.secretName" . }}
    # Read-only volume plus `fsGroup`: the kubelet makes each file 0440,
    # group 10001, which the relay's secret-file rule accepts.
    defaultMode: 0440
    items:
      {{- range splitList "\n" (include "sunrise-server.secretKeys" .) }}
      {{- if . }}
      - key: {{ . }}
        path: {{ . }}
      {{- end }}
      {{- end }}
{{- end }}
{{- end }}

{{- define "sunrise-server.configMounts" -}}
- name: config
  mountPath: /etc/sunrise/sunrise.toml
  subPath: sunrise.toml
  readOnly: true
- name: tmp
  mountPath: /tmp
{{- if include "sunrise-server.hasSecrets" . }}
- name: secrets
  mountPath: /etc/sunrise/secrets
  readOnly: true
{{- end }}
{{- end }}
