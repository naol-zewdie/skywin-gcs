# Deploy the operations server (Docker Compose)

> **Not yet run.** These files were written on a PC without Docker and have not been built or
> started. Expect to fix small things on the first run on a Linux host.

`deploy/compose.yaml` runs three containers on one Linux host:

| Service | What it is | Reachable from |
|---|---|---|
| `server` | `skywin-server` with the operations-centre pages built in | stations and the operations centre, HTTPS on port 8720 |
| `db` | PostgreSQL 17 | the server only (not published) |
| `flightlens` | FlightLens from PyPI, for logs stations could not send themselves | the server; report links on this host only (`127.0.0.1:3001`) |

The server never talks to aircraft. Stations fly without it and push copies whenever they can
reach it (ADR 0007).

## First start

Run these from the `deploy` folder.

1. **Set the database password.** Copy `.env.example` to `.env` and set `POSTGRES_PASSWORD` to
   letters and digits only, because it goes into a URL. `.env` is not committed.

   ```sh
   cp .env.example .env
   sed -i "s/^POSTGRES_PASSWORD=.*/POSTGRES_PASSWORD=$(openssl rand -hex 24)/" .env
   ```

2. **Create the server's TLS certificate.** Use every name and address the stations will type.
   The certificate stays in the `state` volume.

   ```sh
   docker compose run --rm server tls self-signed --name ops.example.org --name 10.0.0.5 --out /var/lib/skywin/tls
   ```

3. **Add operations-centre accounts.** The password is read from stdin, so it does not end up in
   the shell history.

   ```sh
   read -rs PW && printf '%s\n' "$PW" | docker compose run --rm -T server users add ops1 --name "Ops Officer" --role observer
   ```

4. **Register each field station.** This prints the station's sync key once. Only its hash is kept.

   ```sh
   docker compose run --rm server stations add field-station-1
   ```

5. **Start everything.**

   ```sh
   docker compose up -d --build
   docker compose logs -f server      # "Skywin operations server ready: https://0.0.0.0:8720"
   ```

## On each station

1. Save the key from step 4 as `config/ops.key`.
2. Copy the server certificate to the station:

   ```sh
   docker compose cp server:/var/lib/skywin/tls/cert.pem ./ops-server.pem
   ```

   Put it on the station as `config/ops-server.pem`.
3. Uncomment `ops_server:` in `config/station.yaml`, with
   `url: https://ops.example.org:8720`.

The station's Records tab shows whether everything has reached the server.

## Day to day

- **Pages:** the operations centre opens `https://ops.example.org:8720` and signs in with an
  account from step 3. The browser shows the certificate fingerprint, which should match the
  one the server logs at start.
- **FlightLens reports:** links point to `http://localhost:3001` (`report_base` in
  `deploy/server.yaml`). FlightLens has no login, so it is published on this host only. To let
  operators open reports from other machines, put it behind an authenticating reverse proxy and
  change `report_base`.
- **Live view:** the Live page shows each connected station's aircraft and, on demand, its
  payload video. The video reaches browsers over UDP ports 8730-8739 (one per watching
  browser): open them in the firewall and set `SKYWIN_PUBLIC_IP` in `.env` to this host's
  address as operators reach it (its ZeroTier or WireGuard address). Without it the browser is
  offered the container's internal address and the picture never starts.
- **Upgrade:** `git pull`, then `docker compose up -d --build`. Database migrations run when the
  server starts.
- **Backup:** dump the database and copy the `state` volume, which holds the certificate,
  accounts and flight logs.

  ```sh
  docker compose exec db pg_dump -U skywin skywin > skywin-$(date +%F).sql
  docker run --rm -v skywin-ops_state:/s -v "$PWD":/b debian:bookworm-slim tar czf /b/state-$(date +%F).tgz -C /s .
  ```

## Configuration

- **`deploy/server.yaml`:** the server configuration baked into the image. To change it without
  rebuilding, mount your own copy over `/etc/skywin/server.yaml`.
- **Database URL:** comes from `SKYWIN_DATABASE_URL`, which compose builds from `.env`, so no
  file in the image holds the password.
- **Maintenance rules:** the image carries `config/maintenance.yaml`, the same rules the stations
  use, so the fleet page agrees with every station.
- **Ports:** `SKYWIN_PORT` and `FLIGHTLENS_PORT` in `.env`; UDP 8730-8739 for live video. If you change `FLIGHTLENS_PORT`,
  change `report_base` too.
- **Versions:** `RUST_VERSION` (server build) and `FLIGHTLENS_VERSION` are build arguments in the
  two Dockerfiles.
