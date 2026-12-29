# Split Control-Plane / Data-Plane Docker Compose Stack

This Compose stack runs `cc-lb` in split three-service topology backed by PostgreSQL:

- **`proxy-a`** (`cc-lb-proxy --role proxy-worker`): serves LLM proxy traffic on port `8080` and runs Apalis background scheduler workers (`metrics`: `9091`).
- **`proxy-b`** (`cc-lb-proxy --role proxy`): serves stateless LLM proxy traffic on host port `8081` without spawning scheduler worker tasks (`metrics`: `9092`).
- **`admin`** (`cc-lb-admin`): serves the Admin API + embedded Dashboard SPA on port `9090` (`metrics`: `9093`) in PostgreSQL DB-only mode (enqueues background jobs, reads/writes PostgreSQL state directly, fans in live-tail telemetry via `PgListener` + `StorageTailPoller`, and exposes config drafting/download with `save` locked read-only).

## Quick Start

Create the secrets file once. The command refuses to overwrite an existing one:

```bash
cd deploy/compose
(
  umask 077
  set -C
  printf 'CC_LB_MASTER_KEY=%s\nCC_LB_ADMIN_TOKEN=%s\n' \
    "$(openssl rand -hex 32)" "$(openssl rand -hex 24)" > .env
)
```

Start the stack from the same directory, the first time and after every stop:

```bash
docker compose -f docker-compose.split.yml up --build
```

Compose reads `.env` from this directory; variables exported in your shell override it. Keep the file out of source control and back it up together with the database. The master key encrypts the stored credentials, and a new key cannot read them.

Services restart until PostgreSQL is reachable. `docker compose -f docker-compose.split.yml down` keeps the database; add `-v` to delete it. When a proxy stops, open streams get up to 30 seconds to finish (`drain_secs` in `cc-lb.split.toml`), then it closes them. `stop_grace_period: 90s` in the Compose file is only the limit after which Docker kills the container; keep it longer than `drain_secs`.

Use PostgreSQL. A build that also includes SQLite accepts it, but separate files are never shared, and with one shared file admin changes, including key revocation, can take more than a minute to reach the proxy.

Keep at least one `proxy-worker` or `worker` running. Without one, requests to a subscription with an expired token can wait up to 60 seconds.

## Building Individual Image Targets

Run these from the repository root:

```bash
# Default standalone monolith binary (`cc-lb`)
docker buildx build --target distroless -t cc-lb .

# Data-plane proxy/worker binary (`cc-lb-proxy`, no Admin/SPA code compiled)
docker buildx build --target proxy --build-arg FEATURES=postgres -t cc-lb-proxy .

# Control-plane admin binary (`cc-lb-admin`, no Proxy/Engine/Wasmtime router compiled)
docker buildx build --target admin --build-arg FEATURES=postgres -t cc-lb-admin .
```
