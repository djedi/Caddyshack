# Caddyshack

A self-hosted visual control panel and health dashboard for [Caddy](https://caddyserver.com/). Manage your `Caddyfile` with a lossless visual card editor, visualize how domains route into Docker networks and LAN hosts, monitor upstream uptime and TLS certificates, and inspect live Caddy logs — all in a single lightweight Docker container.

Built with **Rust (Axum)**, **Svelte 5**, and **SQLite**.

## Features

- **Visual Site Editor (Lossless)** — Edit sites using structured cards (addresses, routes, upstreams, HTTPS/TLS, basic auth, IP allowlists, headers, snippets) or switch to raw `Caddyfile` mode. Includes **Starter Templates** (*Docker proxy*, *LAN-only proxy*, *Static site*, *Redirect*), live diff preview, route-shadowing warnings, and automatic rollback if Caddy rejects a reload.
- **Sites Dashboard & One-Click Pause** — One compact row per site with a rolled-up health dot (upstream down, `5xx` errors, expiring certificate), a *Routes to* summary (upstream, static root, redirect target or fixed response), 24-hour uptime bars, request & `5xx` counters and certificate days left. Problems sort to the top; filter by Issues, Public, **LAN only**, **Auth** or Disabled, sort by health, site, uptime, traffic or certificate, and one-click **Pause / Re-enable** (comments out a site block cleanly without deleting it).
- **Topology Map** — Interactive flow view mapping Domains → Caddy Proxy → Upstreams & Targets grouped by Docker network, host/LAN IPs, external upstreams, and static/redirect handlers.
- **Smart Problems, Diagnostics & Webhooks** — Continuously checks upstream reachability, DNS resolution (with optional Cloudflare/Porkbun one-click DNS fixes), TLS certificates, and ACME log errors. Groups issues by site, supports per-site **Mute / 24h Snooze**, sends **Discord / Slack / ntfy / Generic** alert webhooks with configurable grace periods, and diagnoses Docker issues (stopped containers, wrong network, stale `network_mode: container:<parent>` namespaces, and opt-in container restarts via `DOCKER_ALLOW_RESTART=true`).
- **Live Caddy Logs** — Filterable log viewer for your Caddy container by host, severity level, HTTP status class (`2xx`–`5xx`), and search text, with expandable raw JSON and 3-second live streaming.
- **Snippets, Globals & History** — Edit global `{ ... }` options and reusable `(snippet)` blocks right in the UI, inspect live Caddy JSON config and raw `Caddyfile`, and restore any previous version from change history.
- **Auth & Passkeys** — Email/password login plus WebAuthn passkeys, light/dark/system theme toggle.

## Quick Start (Docker Compose)

1. Ensure Caddy exposes its admin API on your Docker network in the global options block of your `Caddyfile`:

   ```caddyfile
   {
     admin 0.0.0.0:2019 {
       origins *
     }
   }
   ```

2. Clone the repository and configure `.env`:

   ```bash
   git clone https://github.com/djedi/Caddyshack.git
   cd Caddyshack
   cp .env.example .env
   ```

   Edit `.env` to set `ADMIN_EMAIL`, `ADMIN_PASSWORD`, `RP_ORIGIN`, `RP_ID`, `CADDYFILE_HOST_PATH`, and `SECRET_KEY` (`openssl rand -hex 32`).

3. Start Caddyshack:

   ```bash
   docker compose up -d
   ```

   Or build from source locally:

   ```bash
   docker compose up -d --build
   ```

4. Reverse proxy to `caddyshack:8080` in your `Caddyfile`:

   ```caddyfile
   caddyshack.example.com {
     reverse_proxy caddyshack:8080
   }
   ```

> **Multiple Docker networks:** Caddyshack automatically discovers all networks attached to `CADDY_CONTAINER` for container diagnostics. To TCP-probe container upstreams on additional networks, also attach the `caddyshack` service to those networks in `docker-compose.yml` (Caddyshack will display a warning banner on the Problems page if any are missing).

> **Host-installed Caddy:** If Caddy runs directly on the host instead of Docker, set `CADDY_ADMIN_URL=http://host.docker.internal:2019`, `CADDY_TLS_ADDR=host.docker.internal:443`, and add `extra_hosts: ["host.docker.internal:host-gateway"]`.

## Configuration

| Environment Variable | Purpose | Default |
| --- | --- | --- |
| `ADMIN_EMAIL` | Initial admin email (used only when DB has no users) | — |
| `ADMIN_PASSWORD` | Initial admin password (used only when DB has no users) | — |
| `RP_ORIGIN` | Public URL where you access Caddyshack (WebAuthn / cookies) | `http://localhost:8080` |
| `RP_ID` | Public domain for WebAuthn passkeys | host from `RP_ORIGIN` |
| `CADDY_ADMIN_URL` | Caddy admin API URL | `http://localhost:2019` |
| `CADDY_TLS_ADDR` | Address to TLS-handshake for live certificate inspection (optional) | — |
| `CADDYFILE_PATH` | Path to writable `Caddyfile` inside the container | — |
| `SECRET_KEY` | Encrypts stored DNS provider credentials (AES-256-GCM) | — |
| `EXPECTED_IPS` | Comma-separated public IPs your domains should resolve to | — |
| `CADDY_CONTAINER` | Caddy's Docker container name (for network discovery & logs) | `caddy` |
| `DOCKER_NETWORK` | Fallback Docker network if `CADDY_CONTAINER` can't be inspected | `caddy_default` |
| `DOCKER_IGNORE` | Comma-separated container names excluded from orphan checks | `caddy,caddyshack-app` |
| `DOCKER_ALLOW_RESTART` | Enable opt-in container restart buttons on Problems (`true`/`false`) | `false` |
| `POLL_INTERVAL_SECS` | Upstream health probe interval (seconds) | `60` |
| `DNS_RESOLVERS` | Public DNS resolvers for DNS checks | `1.1.1.1,8.8.8.8` |
| `DATABASE_PATH` | SQLite database path | `caddyshack.db` |
| `BIND` | Listen address | `0.0.0.0:8080` |

### Docker Socket Security

Mounting `/var/run/docker.sock` gives read access to container metadata and Caddy's logs. Note that `:ro` only prevents replacing the socket file — anyone who can talk to the Docker socket effectively has root on the host. For tighter isolation, put [`tecnativa/docker-socket-proxy`](https://github.com/Tecnativa/docker-socket-proxy) in front of it with only `CONTAINERS=1`, `NETWORKS=1`, and `LOGS=1` enabled, and point `DOCKER_HOST` at the proxy.

## Local Development

```bash
# Backend (http://localhost:8080)
cd backend
ADMIN_EMAIL=dev@example.com ADMIN_PASSWORD=devpassword cargo run

# Frontend (http://localhost:5173)
cd frontend
npm ci
npm run dev
```

### Tests

```bash
# Backend unit tests
cd backend && cargo test

# Optional: test lossless round-trip against your own Caddyfile
cd backend && CADDYFILE_TEST=/path/to/Caddyfile cargo test real_file -- --ignored --nocapture

# Frontend unit tests & production build
cd frontend && npm test && npm run build
```

## Architecture Notes

- **Lossless visual editing:** `backend/src/site_model.rs` parses a `Caddyfile` site block into an ordered list of items, each retaining its exact original `raw` lines. Unmodified items emit `raw` verbatim; modified items synthesize clean `Caddyfile` text.
- **Caddy route ordering:** The visual editor displays routes in file order alongside badges for Caddy's effective evaluation order (longest path matcher first, fixed directive precedence) and warns about shadowed routes.

## License

[MIT](LICENSE)
