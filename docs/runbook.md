# Skywin GCS station runbook

For the admin of a field station. Operators use [operator-manual.md](operator-manual.md).
Commands run in PowerShell in the install root. Below, `skywin-core` stands for
`versions\<current>\files\bin\skywin-core.exe` (see `skywin-core update status`).

## 1. Setting up a station

1. Install the signed release (section 6) and copy `config-defaults\` to `config\`. It
   includes `release-keys\`, the keys future updates must be signed with. Check the key id
   against the one operations publishes.
2. Edit `config\station.yaml`:
   - `station_name`: the name painted on the laptop.
   - `aircraft_names`: system id to tail number.
   - `links`: the radio (`serial`) and, if used, the backup link.
   - `mission_limits` and `alerts`: as set by operations.
3. Create accounts. The password is read from the first line of input:
   ```powershell
   skywin-core users add abebe --name "Abebe" --role pilot
   ```
   Roles: `pilot`, `payload`, `commander`, `observer`, `admin`. Repeat `--role` for several.
   Never create the demo accounts (`users seed-demo`) on a real station.
4. For other laptops to connect, make a certificate (section 2).
5. Sync with the operations server, if there is one (section 3).
6. Load each aircraft's signing key (section 4) before its first flight.
7. Start the core and check the audit chain:
   ```powershell
   skywin-core serve
   ```
   ```powershell
   skywin-core audit verify
   ```

## 2. Network and TLS

The core listens on 127.0.0.1 only unless TLS is configured; it refuses to listen on the
network without it.

```powershell
skywin-core tls self-signed --name field-station-1.local --name 192.168.1.10
```

Set `listen: 0.0.0.0:8710` and uncomment `tls:`. Install `config\tls\cert.pem` as trusted on
each station laptop and compare the fingerprint (`skywin-core tls fingerprint`) with the one
the browser shows. Never copy or commit `config\tls\key.pem`.

## 3. Operations server sync

On the server: `skywin-server stations add field-station-1` prints the sync key once. On the
station, save it to `config\ops.key`, copy the server's certificate to
`config\ops-server.pem`, and uncomment `ops_server:`. The Records tab shows what has reached
the server. Stations fly without the server; records queue until it is reachable.

## 4. Signing keys (MAVLink signing)

Turn signing on by uncommenting `signing:` in `config\station.yaml` (`protect: os`, or
`protect: {passphrase_env: NAME}` for a passphrase held in that environment variable). Each aircraft has
its own key. Keys are stored encrypted in the station's key file; only key
ids appear on screen and in logs.

- **First key**: on the **Keys** tab, Make first key, then with the aircraft connected,
  disarmed and on the ground, **Load key onto aircraft** (tier 3, with a reason). The key
  becomes active when the aircraft is seen signing with it. Set `MAV_SIGN_CFG` on the aircraft
  so it refuses unsigned messages. **(to confirm on PX4)**
- **Rotation**: Rotate, with a reason, then load it as above. The old key stays active until
  the new one is loaded.
- **Lost or stolen laptop**: on another station, **Rotate all keys** with the reason, and load
  each new key before the aircraft's next flight. Revoke the lost station's sync key on the
  operations server and remove its accounts.
- A key loaded by other means (QGroundControl over USB): use **Confirm key loaded**.
- If the key file's passphrase is wrong or missing, or the file is damaged, the core does not
  start. It never falls back to flying unsigned. Restore the key file from backup (section 7).

## 5. Backup control

PX4's failsafes act on their own when the station is lost. For manual backup:

- the RC transmitter, bound and range-checked before each flight; or
- QGroundControl on another laptop. With signing enforced, the aircraft refuses QGroundControl
  unless it holds the same key. **(to confirm on PX4)** Decide which backup each crew uses and
  test it on the bench.

`maintenance_mode: true` lets QGroundControl write through the core's router, for parameter
work on the ground only. **Never fly with it on.**

## 6. Updates and rollback

Updates are never automatic. Install only between operations, with every aircraft landed.

1. Copy the release package to the station (USB is fine: it is checked against the signature).
2. Stop the core (close its window, or stop its service).
3. Install:
   ```powershell
   skywin-core update install D:\skywin-gcs-1.1.0 --by your-name
   ```
   It refuses a package not signed by a key in `config\release-keys`, any changed, missing or
   extra file, an older version (unless `--allow-older`), and any install while a core runs.
4. Start the new version and check: sign in, telemetry from an aircraft on the ground, the
   Keys tab shows each aircraft's key active, `skywin-core audit verify` reports intact.
5. If anything is wrong, stop the core and roll back:
   ```powershell
   skywin-core update rollback --by your-name
   ```

Every install, rollback and refusal is written to the audit log.

### Offline maps

Map packages (one per operating area) are installed the same way, with the core stopped. They
are signed with a map key; the station trusts the keys in `map_keys_dir` (default: the release
keys).

```powershell
skywin-maps build --tiles D:\imagery\tiles --elevation D:\imagery\hgt --area addis --name "Addis Ababa" --version 1.0.0 --attribution "Source and licence" --key map.key --out D:\addis-1.0.0
skywin-core maps install D:\addis-1.0.0 --by your-name
skywin-core maps list
skywin-core maps rollback addis --by your-name
```

`--tiles` is a folder of `z/x/y.png` (or `.jpg`, `.webp`; add `--tms` for TMS rows);
`--elevation` holds 1 or 3 arc-second `.hgt` tiles. Packages live in `data\maps\<area>\`
(`maps_dir`), with the previous version kept for rollback. The core checks every package when
it starts and refuses to start if one has changed. Check after installing: the Offline map
button lists the area, and a mission planned inside it shows "Offline map" and "Terrain
clearance" as passed.

## 7. Data and backups

Everything a station keeps is in `data\` (`data_dir`):

| File | Contents |
|---|---|
| `audit.jsonl` | Append-only, hash-chained audit log. Never edit it. |
| `users.yaml` | Accounts and password hashes. |
| `signing\keys.json` | Encrypted signing keys (`signing.keys_file`). |
| `records\` | Mission records, flight logs, video exports. |
| `sessions\` | Telemetry logs per session. |
| `maps\` | Installed offline map packages (`maps_dir`). |
| `core.lock` | Held while the core runs. |

Back up `data\` and `config\` after each day of operations, with the core stopped, to a
medium kept apart from the laptop. With `protect: os` the key file only opens under the same
Windows account on the same machine. For a key file that must be restored on another laptop,
use a passphrase (`passphrase_env`) kept by the admin.

## 8. Incidents

| Symptom | Action |
|---|---|
| Station pages say the core is not reachable | Check the core window for an error. Restart it. The aircraft continues under PX4; restarting sends it nothing. Authority must be taken again. |
| "Another core is running with the data folder" | A core is already running (perhaps minimised or as a service). Use it, or stop it first. |
| Core refuses to start: key file | Wrong or missing passphrase, or a damaged key file. Fix the passphrase variable or restore the file. Do not delete it: the aircraft would refuse an unsigned station. |
| `audit verify` reports a break | Stop. Keep the laptop as it is and report to operations: the log was changed outside the core. |
| Messages fail the signature check | The aircraft holds a different key, or someone replays its messages. Do not fly it from this station until the key is reloaded on the ground. |
| Link down during flight | Operators follow the alert. PX4's link-loss failsafe acts. Check radio, antenna, cable; the core uses the backup link if configured. |
| Station laptop lost | Section 4, "Lost or stolen laptop". |

After any incident in flight, close the mission record with the outcome and reason, and send
the record and audit log to operations (they sync automatically when the server is reachable).
