# Deploying `u-registry`

`u-registry` is the hardened HTTP package registry server for U-Lang. It stores immutable package bundles as JSON files under `<data-dir>/<name>/<version>.json`, computes/verifies FIPS 180-4 SHA-256 digests, validates package names, SemVer versions, and relative file paths, supports scoped RBAC tokens and version yanking/unyanking, enforces per-IP rate limiting, emits structured JSON audit logs, and shuts down gracefully on `SIGINT`/`SIGTERM`.

## Runtime Interface

### CLI Flags

| Flag | Default | Description |
|---|---|---|
| `--addr`, `-a <HOST:PORT>` | `127.0.0.1:7878` | TCP bind address and port (no env var override; pass `0.0.0.0:7878` in containers). |
| `--data-dir`, `-d <DIR>` | `registry-data` | Directory where published packages are stored (pass `/data` in containers). |
| `--token <SECRET>` | `UL_REGISTRY_TOKEN` | Legacy Bearer token granting `publish`, `yank`, and `admin` on `*`. Prefer the env var or `--tokens-file` so secrets do not appear in process arguments. |
| `--tokens-file <PATH>` | `UL_REGISTRY_TOKENS_FILE` | Path to a JSON file containing SHA-256-hashed scoped RBAC tokens. |
| `--audit-log <PATH>` | `UL_REGISTRY_AUDIT_LOG` | Optional file path to append single-line JSON audit records (defaults to `stderr`). |
| `--rate-limit <N>` | `UL_REGISTRY_RATE_LIMIT_PER_MIN` (`120`) | Max HTTP requests per minute per client IP (`0` disables rate limiting). |
| `--help`, `-h` | — | Print usage and exit. |

Unknown arguments exit with status `2`.

### Environment Variables

| Variable | Used by | Description |
|---|---|---|
| `UL_REGISTRY_TOKEN` | `u-registry` (server) | Legacy Bearer token granting `publish`, `yank`, and `admin` on `*`. Kept for backwards compatibility. If neither `UL_REGISTRY_TOKEN` nor `UL_REGISTRY_TOKENS_FILE` is set, mutating endpoints return `401 Unauthorized`. |
| `UL_REGISTRY_TOKENS_FILE` | `u-registry` (server) | Path to JSON file of SHA-256-hashed scoped tokens (`publish`, `yank`, `admin`) restricted by package patterns (`"*"`, `"prefix*"`, or exact name). |
| `UL_REGISTRY_RATE_LIMIT_PER_MIN` | `u-registry` (server) | Fixed-window per-IP request limit per minute (default: `120`; `0` disables). Exceeding the limit returns `429 Too Many Requests` with `Retry-After`. |
| `UL_REGISTRY_AUDIT_LOG` | `u-registry` (server) | File path for appending structured JSON audit logs. When unset or empty, audit records are written to `stderr`. |
| `UL_REGISTRY` | `ul pkg` (client) | Base registry URL **including `/api/v1` and without a trailing slash** (default: `https://packages.u-lang.dev/api/v1`). |
| `UL_REGISTRY_TOKEN` | `ul pkg` (client) | Sent as `Authorization: Bearer <token>` on package requests such as `ul pkg publish`. |

### HTTP Endpoints

| Method | Path | Auth | Notes |
|---|---|---|---|
| `GET` | `/health` | None | Returns `200 OK` with `{"status":"ok","packages":<count>}`. |
| `GET` | `/api/v1/packages` | None | Returns JSON array of all indexed packages. `latest` excludes yanked versions; `yanked_versions` is included when non-empty. |
| `GET` | `/api/v1/search?q=<query>` | None | Matches package name, description, and keywords (empty `q` returns all). |
| `GET` | `/api/v1/packages/<name>` | None | Returns package metadata (`versions`, `latest`, `description`, `keywords`, optional `yanked_versions`). |
| `GET` | `/api/v1/packages/<name>/<version>` | None | Returns stored package bundle JSON (including `sha256` and `yanked`). Yanked versions remain downloadable by exact version for `ul.lock` reproducibility. |
| `PUT` / `POST` | `/api/v1/packages/<name>/<version>` | Bearer (`publish` or `admin`) | Publishes a bundle (`201 Created`). Overwrites return `409 Conflict`. Insufficient scope/package returns `403 Forbidden`. |
| `POST` | `/api/v1/packages/<name>/<version>/yank` | Bearer (`yank` or `admin`) | Marks an existing version as `yanked: true` (`200 OK`), excludes it from `latest`, and persists to disk atomically. |
| `POST` | `/api/v1/packages/<name>/<version>/unyank` | Bearer (`yank` or `admin`) | Marks an existing version as `yanked: false` (`200 OK`) and restores it as eligible for `latest`. |

### Built-in Limits & Shutdown

- Request body cap: `8 MiB` (`413 Payload Too Large`).
- Concurrent connections cap: `64` (`503 Service Unavailable`).
- Rate limit: `120` req/min/IP by default (`429 Too Many Requests` with `Retry-After` header); expired buckets are evicted lazily to keep memory bounded.
- Socket read/write timeout: `10s`.
- Header limits: `8192` bytes per request line, `128` headers max.
- Plain HTTP/1.1 (`Connection: close`): always terminate TLS in front of `u-registry` using a platform proxy or reverse proxy.
- Graceful shutdown: `u-registry` polls its listener with a short timeout and handles `SIGINT`/`SIGTERM` (Unix) and console control events (Windows), stopping new accepts and draining active connections (up to `10s`) before exiting.

### Scoped RBAC Tokens (`UL_REGISTRY_TOKENS_FILE`)

Tokens are stored **only as 64-character SHA-256 hex digests** (case-insensitive on load). Incoming `Authorization: Bearer <token>` values are hashed with SHA-256 and compared in constant time across all configured entries.

Both a JSON array and a JSON object map (keyed by username) are accepted:

```json
[
  {
    "token_sha256": "<64-char-sha256-hex>",
    "user": "ci-bot",
    "scopes": ["publish"],
    "packages": ["acme-*", "my-pkg"]
  },
  {
    "token_sha256": "<64-char-sha256-hex>",
    "user": "release-mgr",
    "scopes": ["yank"],
    "packages": ["*"]
  }
]
```

```json
{
  "ops-admin": {
    "token_sha256": "<64-char-sha256-hex>",
    "scopes": ["admin"],
    "packages": ["*"]
  }
}
```

Valid scopes are `"publish"`, `"yank"`, and `"admin"` (`"admin"` implies all scopes). Package patterns accept `"*"` (all packages), `"prefix*"` (prefix match), or an exact package name. Generate a token hash with:

```sh
TOKEN="$(openssl rand -hex 32)"
printf '%s' "$TOKEN" | sha256sum | awk '{print $1}'
```

When `UL_REGISTRY_TOKEN` is also set, it continues to work as a legacy full-access token (`actor: "legacy-token"`).

### Structured Audit Logging

Every `publish`, `yank`, `unyank`, and authentication failure (`401`/`403`) emits a single-line JSON record to `stderr` (or appends to `UL_REGISTRY_AUDIT_LOG` when set):

```json
{"ts":"2026-12-30T21:54:38Z","action":"publish","actor":"ci-bot","pkg":"acme-core","version":"1.2.0","status":201,"ip":"127.0.0.1"}
{"ts":"2026-12-30T21:55:01Z","action":"yank","actor":"release-mgr","pkg":"acme-core","version":"1.2.0","status":200,"ip":"127.0.0.1"}
{"ts":"2026-12-30T21:55:12Z","action":"auth_failure","actor":"anonymous","pkg":"acme-core","version":"1.2.0","status":401,"ip":"10.0.0.5"}
```

Plaintext Bearer tokens are **never** written to audit logs, startup logs, or error responses.

## Local Run

From the repository root:

```sh
export UL_REGISTRY_TOKEN="$(openssl rand -hex 32)"
cargo run --release -p u-registry -- --addr 127.0.0.1:7878 --data-dir ./registry-data
```

Verify health:

```sh
curl -fsS http://127.0.0.1:7878/health
```

## Docker

> **Build context:** Always build from the **repository root** (`.`) because `u-registry` depends on `compiler/` and compile-time embedded docs (`docs/CHEATSHEET.md`, `docs/ERROR_CODES.md`, `docs/ul.toml.schema.json`, `llms.txt`). `registry/Dockerfile` explicitly copies only the required files so `target/`, `.git/`, secrets, and local data are never included in the build context layers. `registry/.dockerignore` is provided for `registry/`-scoped ignore patterns.

```sh
docker build -f registry/Dockerfile -t u-registry:latest .

docker run -d \
  --name u-registry \
  --restart unless-stopped \
  -p 127.0.0.1:7878:7878 \
  -e UL_REGISTRY_TOKEN="$(openssl rand -hex 32)" \
  -v u-registry-data:/data \
  --read-only \
  --tmpfs /tmp \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  u-registry:latest
```

The container runs as non-root user `uregistry` (UID/GID `10001:10001`). Docker initializes a new named volume with ownership copied from `/data` in the image, so `/data` is writable without extra permissions. If you use a host bind mount instead (e.g. `-v /srv/u-registry:/data`), ensure the host directory is owned by `10001:10001`.

## Docker Compose

```sh
export UL_REGISTRY_TOKEN="$(openssl rand -hex 32)"
docker compose -f registry/docker-compose.yml up -d --build
docker compose -f registry/docker-compose.yml ps
```

`registry/docker-compose.yml` configures:
- Named persistent volume `u-registry-data:/data`
- Required `UL_REGISTRY_TOKEN` environment variable (fails fast if unset)
- `read_only: true`, `tmpfs: [/tmp]`, `cap_drop: [ALL]`, `no-new-privileges:true`
- Healthcheck against `http://127.0.0.1:7878/health`
- Port bound to `127.0.0.1:7878` by default for reverse-proxy TLS termination

## Platform Deployments

### Fly.io

Run from the repository root using [`registry/fly.toml`](fly.toml):

```sh
# 1. Update `app = "u-registry"` in registry/fly.toml to a globally unique name.
fly apps create <your-unique-app-name>

# 2. Create a persistent volume (Fly volume names use underscores, not hyphens).
fly volumes create u_registry_data --region iad --size 1 -c registry/fly.toml

# 3. Store the publish token as a Fly secret (never in fly.toml).
fly secrets set UL_REGISTRY_TOKEN="$(openssl rand -hex 32)" -c registry/fly.toml

# 4. Deploy with the repo root as build context.
fly deploy -c registry/fly.toml
```

`fly.toml` enforces HTTPS (`force_https = true`), keeps one machine running (`auto_stop_machines = "off"`, `min_machines_running = 1`) for the attached volume, matches `concurrency.hard_limit = 64` to the server's connection cap, and checks `GET /health`.

### Render

1. Create a **Web Service** from this repository.
2. Set **Environment** to **Docker**, **Docker Context** to `.` (repository root), and **Dockerfile Path** to `registry/Dockerfile`.
3. Attach a **Persistent Disk** mounted at `/data`.
4. Add environment variable `UL_REGISTRY_TOKEN` (mark as secret; generate a strong random hex token).
5. Set **Health Check Path** to `/health`.
6. Use the default container port `7878`. (Render terminates TLS automatically.)

### Railway

1. Create a new service from this repository.
2. Configure the build to use Dockerfile `registry/Dockerfile` with repository root (`.`) as build context.
3. Attach a **Volume** mounted at `/data`.
4. Set variable `UL_REGISTRY_TOKEN` in the Railway Variables tab.
5. Expose service port `7878` and set healthcheck path to `/health`. (Railway terminates TLS automatically.)

### VPS + Reverse Proxy (TLS)

Run `u-registry` bound to `127.0.0.1:7878` via Docker Compose (above), then terminate TLS with Caddy or Nginx.

#### Caddy

```caddyfile
registry.example.com {
    reverse_proxy 127.0.0.1:7878
    request_body {
        max_size 8MB
    }
}
```

#### Nginx

```nginx
server {
    listen 443 ssl http2;
    server_name registry.example.com;

    ssl_certificate     /etc/letsencrypt/live/registry.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/registry.example.com/privkey.pem;

    client_max_body_size 8m;

    location / {
        proxy_pass http://127.0.0.1:7878;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_read_timeout 15s;
        proxy_send_timeout 15s;
    }
}
```

## Managing `UL_REGISTRY_TOKEN`

- Generate tokens with a CSPRNG, e.g. `openssl rand -hex 32`.
- Never commit tokens, `.env` files, or secrets into git or `ul.toml` / `fly.toml`.
- Rotate by updating `UL_REGISTRY_TOKEN` in your runtime secret store and restarting the container or service.
- Do not pass `--token` on the command line in production environments where local users can inspect process arguments.

## Backups of `/data`

Because published versions are immutable JSON files, backing up `/data` is straightforward and consistent.

With Docker / Compose named volume:

```sh
docker run --rm \
  -v u-registry-data:/data:ro \
  -v "$(pwd)":/backup \
  alpine tar czf "/backup/u-registry-data-$(date +%Y%m%d).tar.gz" -C /data .
```

Restore into a fresh volume:

```sh
docker run --rm \
  -v u-registry-data:/data \
  -v "$(pwd)":/backup:ro \
  alpine sh -c 'tar xzf /backup/u-registry-data-YYYYMMDD.tar.gz -C /data && chown -R 10001:10001 /data'
```

On Fly.io, Fly snapshots attached volumes automatically; you can also trigger on-demand snapshots with:

```sh
fly volumes snapshots create <volume-id>
```

## Publishing and Installing Packages with `ul pkg`

Point `UL_REGISTRY` at your deployed registry's `/api/v1` base URL (without a trailing slash):

```sh
export UL_REGISTRY="https://registry.example.com/api/v1"
export UL_REGISTRY_TOKEN="<your-publish-token>"

# From a package directory containing ul.toml
ul pkg publish

# Search, install, or add a dependency
ul pkg search my-pkg
ul pkg install my-pkg
ul pkg add my-pkg 0.1.0
ul pkg update
```

For quick smoke-testing against a local instance:

```sh
export UL_REGISTRY="http://127.0.0.1:7878/api/v1"
export UL_REGISTRY_TOKEN="<your-publish-token>"
ul pkg publish
```
