# deploy

The deployment material for the sync relay: the Helm chart (`helm/sunrise-server`), the reverse-proxy
configs we ship (`caddy/`, `nginx/`), the pod that restores a chart's backup
(`helm/restore-pod.yaml`), and `test/`, which drives a real relay through each of them.
[`docs/06-server/self-hosting.md`](../docs/06-server/self-hosting.md) explains how to use them.
