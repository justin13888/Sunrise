# sunrise-server

The self-hostable sync relay: REST + SSE sync, OIDC sign-in and SQLite storage. It only ever stores and forwards ciphertext.

Deploying it (Docker image or Helm chart) is covered in
[`docs/06-server/self-hosting.md`](../../docs/06-server/self-hosting.md). `mise run docker-build`
builds the image the release workflow publishes, and `mise run openapi` regenerates the
OpenAPI description in `schemas/generated/` from the handlers.
