# TJXY

<p align="center">
  <img src="admin/public/brand/tjxy-mark.webp" alt="TJXY" width="128">
</p>

<p align="center">
  A self-hosted, Jellyfin-compatible media catalog for local and cloud libraries.
</p>

<p align="center">
  <strong>English</strong> | <a href="README.zh-CN.md">简体中文</a>
</p>

TJXY separates a media title from the files and storage providers that supply
it. One movie, episode, or track can therefore keep a stable catalog identity
while its playable sources live on local disks, Google Drive, or OneDrive.

The project includes a browser media client, an administrator console, a Rust
HTTP server, and a terminal diagnostic console. The recommended installation
pulls a published Docker image. Native builds, source builds, and Linux
archives remain available for maintainers.

> [!IMPORTANT]
> TJXY is under active development and does not yet implement the complete
> Jellyfin API. Check the [API compatibility matrix](docs/api-parity.md) before
> depending on a specific Jellyfin client or endpoint.

## Features

- **Unified media catalog & storage:** model titles independently from physical
  files, alternate copies, subtitles, and storage locations. Supports
  root-confined local disks (the configured local path remains authoritative
  across remounts; Unix device and inode changes act as remount signals while
  keeping the stored root namespace stable), Google Drive, Shared Drives, and
  OneDrive Personal without exposing provider credentials to the browser, plus
  a server folder browser, path editing that preserves storage root identity,
  and STRM target support.
- **Metadata pipeline & Emby import:** discover movies, series, episodes, and
  music from file names and local NFO/artwork (including episode thumbs and
  series-folder season posters), with optional TMDb (year-constrained candidate
  matching within one year, including relaxed searches; otherwise naming
  metadata is retained), MusicBrainz, and TheAudioDB enrichment. Includes local
  metadata storage statistics and orphan cleanup, item links to TMDb, IMDb, and
  TVDB, and an administrator Emby API import pipeline with encrypted
  credentials, dry-run, pause/resume, and publication controls.
- **Direct playback, multi-route streaming & external players:** prepare
  session-scoped playback URLs, stream bounded byte ranges, select subtitles
  and sources, copy temporary direct links, or launch external players
  (PotPlayer, VLC, IINA, Infuse, and nPlayer) while preserving play state,
  favorites, and resume progress with `UserDataChanged` updates. Supports
  multi-origin stream routing with latency measurement and automatic failover,
  and works across browser, desktop, mobile, and compatible Jellyfin clients.
- **Personal BT cloud drive & library torrent downloads:** integrate
  Transmission or qBittorrent for administrator library downloads (with path
  mapping and automatic folder scan on completion) and isolated per-user
  personal **Cloud drive** spaces featuring deduplicated storage, virtual file
  links, playback while downloading, quotas, live SSE progress, delayed cleanup,
  and 400-day traffic analytics.
- **IPTV live TV & catchup replay:** browse CCTV, Satellite, and Digital channel
  groups in `/app/iptv` inside the desktop and mobile app shells with XMLTV EPG
  schedules, rolling-window live HLS playback, and catchup replay with automatic
  live fallback.
- **Discovery, rankings, AI assistant & announcements:** browse TMDb top-rated
  movie and series rankings (linked to local catalog items) plus yesterday's
  server ranking; optionally connect an OpenAI-compatible AI assistant grounded
  in visible catalog items and watch history (with model discovery, reasoning
  effort controls, daily global/per-user token limits, concurrency/rate
  admission, and usage analytics); publish administrator Markdown announcements
  (Standard and Popup) with versioning and per-user read receipts.
- **Web applications, themes & branding:** serve the responsive `/app/` media
  client and `/admin/` administrator console from the same server, with built-in
  **Classic** and **Cinema** client themes, customizable site branding (title,
  subtitle, logo, favicon), and bilingual UI support (English and 简体中文).
- **Users, Passkeys & access control:** Argon2id passwords (minimum 8
  characters), 30-day default / 180-day remember-me server-side sessions,
  username-first WebAuthn Passkeys, QR sign-in (`/app/profile/authorize`),
  device/session revocation, interactive-administrator-only API keys, account
  and IP login throttling, and structured audit logging.
- **Client releases & repository sync:** distribute Windows (`.exe`, `.msi`),
  macOS (`.dmg`, `.zip`), Linux (`.appimage`, `.deb`, `.rpm`), Android (`.apk`),
  and unsigned iOS (`.ipa`) installers via manual uploads or automated private
  GitHub / GitHub Enterprise release sync, with native in-app updates and a
  home-page browser download card (including browser sideloading for unsigned
  iOS packages).
- **Databases, caching & operational tooling:** supports SQLite, PostgreSQL
  (managed or external), and MySQL; optional Redis read cache
  (`auto`/`enabled`/`disabled`); durable adaptive-concurrency scan tasks with
  diagnostics, health checks (`/health/ready`), structured rotating logs, a
  diagnostic TUI (`tjxy-tui`), and persistent installation configuration.

## Quick Start

The recommended end-user installation pulls the published Docker image. The
launcher creates persistent storage, starts Compose, and waits until the
services are healthy. You do not need Node.js, Rust, or `HEROUI_KEY` on the
deployment host.

### Requirements

- Docker Engine with a recent Compose v2 plugin

### Published Docker Image

Multi-platform images (`linux/amd64` and `linux/arm64`) are published to GHCR
with per-release version tags and a rolling `latest` tag. Check
[GitHub Releases](https://github.com/youtonghy/TJXY/releases) for the current
tag and pin a specific version tag in production (for example `0.0.13`).

The repository and GHCR package are currently private, so authenticate before
the first pull:

```bash
docker login ghcr.io
./tjxy-setup \
  --runtime docker \
  --database postgres \
  --image ghcr.io/youtonghy/tjxy:0.0.13 \
  --media /path/to/media
```

`TJXY_IMAGE=ghcr.io/youtonghy/tjxy:0.0.13` is equivalent to `--image`. Rerun
the same command with a new tag to pull an updated image and recreate the
application container.

### Managed PostgreSQL

The command above provisions PostgreSQL automatically. You can also run the
interactive launcher and pass the published image:

```bash
./tjxy-setup --image ghcr.io/youtonghy/tjxy:0.0.13
```

Choose **Docker** and **managed PostgreSQL**, or provide the choices directly:

```bash
./tjxy-setup \
  --runtime docker \
  --database postgres \
  --image ghcr.io/youtonghy/tjxy:0.0.13 \
  --media /path/to/media \
  --port 8096
```

The launcher stores configuration under `.tjxy/config` and application data
under `.tjxy/data` unless other paths are supplied. On Linux, run it as the
account that should own those directories. Open
`http://127.0.0.1:8096/setup/` after startup and create the first administrator.
After the first run, omitting `--media` reuses the path saved in
`.tjxy/media-path`; pass `--media` explicitly only when changing the mapping.

Managed PostgreSQL credentials are generated locally in
`.tjxy/postgres-password`, are never printed, and are not sent to the browser.
The database is available only on the Compose network. Its data remains in the
`tjxy-setup_tjxy-postgres` Docker volume when the application is stopped.

### External Database

Use an existing SQLite, PostgreSQL, or MySQL database by selecting external mode:

```bash
./tjxy-setup \
  --runtime docker \
  --database external \
  --image ghcr.io/youtonghy/tjxy:0.0.13 \
  --media /path/to/media
```

Enter the database settings in the browser setup. A database running on the
Docker host must be addressed as `host.docker.internal`, not `localhost`. The
Compose configuration adds the Linux `host-gateway` mapping and also works with
Docker Desktop.

TJXY opens PostgreSQL sessions with `jit=off`, sent as a startup option, because
JIT compilation of the work-queue claim costs far more than the query itself. A
connection pooler in front of PostgreSQL, such as PgBouncer, must accept that
option, for example with `ignore_startup_parameters = options`. Each pooled
connection also keeps up to 512 prepared statements, so wide catalog queries
reuse their plans; budget PostgreSQL memory for a few tens of MB per connection.

### Storage and Ports

| Option | Default | Container path / behavior |
| --- | --- | --- |
| `--config-dir PATH` | `.tjxy/config` | `/config`, including `tjxy.toml` |
| `--data-dir PATH` | `.tjxy/data` | `/data`, including assets and logs |
| `--media PATH` | `./media` | `/media`, available for media libraries and STRM targets |
| `--media-mode ro` | `rw` | Mount media read-only |
| `--port PORT` | `8096` | Publish the TJXY HTTP service |
| `--image IMAGE` | unset (source build) | Recommended: `ghcr.io/youtonghy/tjxy:<tag>`. Omit only when building from a checkout |

TJXY publishes only on `127.0.0.1` by default. Keep this setting when using an
SSH tunnel or reverse proxy on the same host. For direct LAN access, explicitly
publish on every interface and protect the port with a firewall:

```bash
TJXY_PUBLISH_HOST=0.0.0.0 ./tjxy-setup \
  --runtime docker \
  --database postgres \
  --image ghcr.io/youtonghy/tjxy:0.0.13 \
  --port 8096
```

Use a TLS reverse proxy before exposing TJXY outside a trusted network.

### Operations and Upgrades

```bash
./tjxy-setup status
./tjxy-setup logs
./tjxy-setup stop
```

`stop` removes containers and the Compose network but preserves bind-mounted
files and the managed PostgreSQL volume. To update a published-image deployment,
back up the database and host directories, then rerun the same command with the
new version tag. The launcher pulls the image before recreating TJXY.

Filesystem storage upgrades persist a root-scoped path-index state. When the
mounted device or root inode changes, TJXY keeps the service healthy but returns
`503 Service Unavailable` with `Retry-After: 5` for media under that root until
one recursive validation and title publication complete. After a transient
database outage, startup and the background maintainer reclaim expired work
leases and requeue the jobs; recursive validation backs off while waiting for
staged children instead of retrying at a fixed high frequency. Do not restart
the container repeatedly during this rebuild; progress logs include the root,
scanned directory/object counts, revision, and elapsed time. Obsolete
title-discovery work is retired before workers start, and request handling never
performs a recursive filesystem search.

Releases that include new database migrations cannot be rolled back simply by
starting an older binary, because an older binary rejects a database containing
an unknown migration. Roll back only with a schema-compatible build or by
restoring the pre-upgrade database backup together with the older image.

Do not run `docker compose down --volumes` unless the managed PostgreSQL
database is intentionally being deleted.

## Feature Guides

### Multiple Stream Addresses

When the same server is reachable through several origins (for example a CDN, a
domestic line, and a LAN address), list them under **System settings → Stream
addresses**. Each entry is a name plus `scheme://host[:port]` without a path; up
to 10 are allowed. Signed-in web and desktop clients time `/System/Ping` on
every address and the address they opened, then load video, audio,
external-player links, and posters from the fastest one. API requests and the
sign-in session always stay on the opened address. Users can switch to a
specific line, or back to automatic, from the player page or their profile;
clients re-read the address list whenever they check routes, so changes appear
without signing in again. Measurements are kept for a day: playback starts on
the best known line at once and the lines are re-measured in the background. In
automatic mode a line that fails, shows nothing for 6 seconds, or keeps
buffering for 10 seconds falls back to the next one, ending at the opened
address, which is never timed out.

Every address must proxy to this server without rewriting paths or query
strings. Posters are fetched cross-origin with the bearer token, so every
address users may open, including the public URL, must be listed for those
requests to be allowed; HTTPS pages ignore HTTP addresses.

### Torrent Downloads (Libraries)

Administrators can send torrents to Transmission or qBittorrent from
**Operations → Downloads**. Add a downloader under the **Downloaders** tab (its
Web UI address, username, and password), then use **Add torrent** with a magnet
link or a `.torrent` file and choose a library, one of its local folders, and an
optional sub-folder. TJXY polls the downloader every few seconds and, once the
download finishes, queues a scan of that library folder so the new files appear
without a manual scan. TJXY never moves, renames, or deletes downloaded files,
and seeding is left to the downloader.

- Passwords are encrypted with `TJXY_CREDENTIAL_KEYRING` and are never
  returned by the API; the feature is unavailable without a keyring.
- Only local filesystem library folders can be download targets.
- When the downloader sees the media folders under a different path (Docker, or
  another machine with a shared mount), fill in **Path mapping**: the path as
  TJXY sees it and the same path as the downloader sees it.
- Turn on the downloader's suffix for incomplete files (Transmission
  "Append .part", qBittorrent "Append .!qB extension") so half-downloaded files
  are not picked up early by real-time folder monitoring.
- Downloader addresses may be private LAN `http://` URLs; only administrators
  can configure them.

### Personal BT Cloud Drive

Each user can have a private **Cloud drive** in the app, filled by torrents they
add. This space is separate from the media libraries: its content is never
scanned, matched, or shown on the home page, in search, or in rankings.

- Set it up under **Operations → BT management → Settings**: pick a downloader
  and an existing folder on the TJXY host that neither contains nor sits inside
  a library folder. The downloader's path mapping applies to this folder.
- Administrators can always use it; enable other users on their edit page
  (**BT downloads**) or under **BT management → Users**. Turning it off keeps
  their torrents.
- The drive has four pages: **Files**, **Downloads**, **Traffic** and
  **Space**. A status strip above them shows the current download speed, space
  used and this month's traffic. Download speed, progress and remaining time
  update live (once a second by default) and fall back to polling when the live
  stream is unavailable.
- Each torrent is always downloaded whole and saved once in
  `<folder>/<info-hash>/`. When several users add the same torrent it is
  downloaded once and shared; users never see each other's drives.
- **Files** are links, not copies. Creating folders, renaming, moving and
  deleting only change the user's own links in the database; the downloaded
  files on disk and in the downloader are never renamed or moved. Finished
  files can be downloaded directly (with resume support) under their drive
  name.
- Deleting a link frees the user's space at once. A file on disk is removed
  only when nobody links to it any more and a grace period has passed (default 7
  days, `0` removes it at the next hourly cleanup). Adding the same torrent
  again within the grace period restores it without downloading. When every file
  of a torrent is unused, TJXY asks the downloader to remove the torrent and its
  data. When only some files are unused, TJXY waits until the torrent has
  finished, removes it from the downloader but keeps its data (it stops
  seeding), then deletes just those files. **BT management → Files** lists what
  is waiting and can clean it up now; removing a torrent for everyone still
  takes effect immediately.
- Quotas: a default storage quota, number of downloads at once and monthly
  traffic quota, each with per-user overrides. Every file a user keeps counts
  its full size against them, even when shared. Administrators are not limited.
  A `.torrent` file that does not fit is rejected; a magnet link is rejected
  only when the user is already at the quota, and is paused once its size is
  known if it does not fit.
- Monthly traffic is the data downloaded for the user's torrents (shared
  downloads are split between owners) plus what they play or download from the
  drive, counted per UTC calendar month. Uploads are shown but not counted. Once
  the quota is used up, new downloads are refused and the user's running
  downloads pause (a shared torrent pauses only when all its owners are over);
  they resume next month or when the quota is raised. Files already downloaded
  stay available. A pause set by an administrator is never lifted by this.
- Users can retry a failed or missing download. Otherwise pause, resume and
  speed limits are for administrators only.
- Files can be played while the torrent downloads. TJXY asks the downloader to
  fetch pieces in order (qBittorrent, and Transmission 4.1 or later) and serves
  only the part already downloaded; a request past it waits up to 10 seconds,
  then answers `503` with `Retry-After`. MP4 files whose index sits at the end
  usually cannot start until that part arrives; MKV and similar formats start
  sooner. Playback is direct (no transcoding), so browsers may not play every
  format; the desktop app plays more. TJXY reads the files without following
  symbolic links.
- The app remembers where each user stopped in each file and resumes there;
  watching 95% or more marks the file as watched.
- **BT management** (`/admin/bt/<tab>`, linkable) also shows a live overview,
  every task with pause, resume and speed limits (and defaults for new
  torrents), per-file progress, and daily download, upload and per-user traffic
  (kept 400 days). Settings include the live update interval (1 to 5 seconds)
  and the cleanup grace period (0 to 365 days). It lists hash folders that no
  torrent refers to and can delete them; this and the cleanup above need write
  access to the BT folder.
- A torrent already being downloaded into a library is rejected here, because a
  downloader keeps one save folder per torrent.

### Client Releases & Repository Sync

Administrators upload Windows (`.exe`, `.msi`), macOS (`.dmg`, `.zip`), Linux
(`.appimage`, `.deb`, `.rpm`), Android (`.apk`), and unsigned iOS (`.ipa`)
installers for `x64`, `arm64`, or `universal` under **Client releases** and mark
the latest version per platform and architecture. Packages are stored in
`<assets dir>/client-releases` (2 GiB per upload). Signed-in native clients check
`GET /ClientUpdates/Latest` and download through
`GET /ClientUpdates/{id}/Download`, which supports resumable ranges.

Instead of uploading manually, administrators can enter a private GitHub (or
GitHub Enterprise) repository address and a read-only access token under
**Repository sync**. The server imports installers from the latest published
release (drafts and pre-releases are skipped), verifies their size and SHA-256
digest, and marks a newer version as latest without overriding a newer manual
upload. It checks at startup, every 6 hours, and when clients check for updates
(at most every 10 minutes), keeping the 3 newest imports per platform and
architecture. The token is stored encrypted with the credential keyring and
never reaches clients.

Signed-in browser users see a download card on the home page that requests a
5-minute link from `POST /ClientUpdates/{id}/DownloadLink`. Because iOS cannot
install unsigned packages itself, the iOS app and the home page open that link
in the browser; users sign and install the `.ipa` with a sideloading tool such
as AltStore, SideStore, or ESign.

### IPTV Live TV & Catchup Replay

The desktop (Tauri) and mobile app shells expose an **IPTV** section at
`/app/iptv` featuring CCTV, Satellite, and Digital channel groups. Stream
resolution and playlist loading run through the native shell fetch bridge
on-device (unavailable in plain browser sessions because the upstream endpoints
do not send CORS headers).

- **EPG guide:** fetches XMLTV schedules (best-effort) to show now-playing
  programmes on channel cards and full programme listings on the player page.
- **Live & catchup playback:** JCE-capable channels use a rolling-window live
  HLS session with fallback to raw stream URLs; supported channels also offer
  programme catchup replay and automatically fall back to the live stream if
  replay fails.

### Themes, Announcements, Rankings & AI Assistant

- **Client themes & branding:** administrators configure `/app/` themes under
  **System → Theme** (`/admin/settings/theme`), choosing between
  **Classic** (`contentWidth`: `standard` or `wide`; `accent`: `teal` or
  `emerald`) and **Cinema** (`density`: `comfortable` or `compact`;
  `contentWidth`: `standard` or `wide`; `accent`: `crimson`, `gold`, or
  `teal`), while `/admin/` keeps a fixed, reliable UI. See
  [Theme development](docs/themes.md) for theme architecture details.
- **Announcements:** create, edit, publish, archive, and delete Markdown
  announcements under **Announcements** (`/admin/announcements`), supporting
  **Standard** and **Popup** types, content versioning, and per-user read
  receipts.
- **Rankings & external links:** `/app/rankings` displays TMDb top-rated movies,
  TMDb series (linked directly to matching local library items), and yesterday's
  playback ranking on this server. Item detail pages also link directly to TMDb,
  IMDb, and TVDB when provider IDs are available.
- **AI assistant:** configure an OpenAI-compatible provider under **System → AI
  assistant** (`/admin/settings/ai`) with model discovery, connection testing,
  per-model reasoning effort (`off`, `low`, `medium`, `high`, `xhigh`, `max`),
  custom system prompt, daily global/per-user token limits, and usage analytics.
  Conversations in `/app/ai` only read titles and watch
  history visible to the signed-in user.
- **Emby import & metadata management:** `/Admin/Imports/Emby` lets
  administrators stage an Emby import (credentials encrypted via
  `TJXY_CREDENTIAL_KEYRING`), test in dry-run mode, pause/resume jobs, and
  publish imported data into a target library and user. Under **System →
  Metadata** (`/admin/settings/metadata`), administrators can also inspect local
  metadata file counts/sizes, configure the local metadata path, and clean up
  orphaned or unregistered files.

## Playback & Jellyfin Compatibility

### Client Playback Modes

TJXY implements the Jellyfin direct-play subset rather than server-side
remuxing or transcoding:

- **Browser client:** advertises only containers browsers handle reliably and
  therefore does not advertise MKV.
- **Desktop app:** supports native playback in the desktop shell and uses local
  FFmpeg when needed to convert browser-incompatible containers into complete,
  bounded, seekable VOD HLS playlists.
- **Mobile app:** selects sources natively playable on the device.
- **External players:** item and player pages can copy temporary playback links
  or launch **PotPlayer**, **VLC**, **IINA**, **Infuse**, or **nPlayer**
  according to the current OS using short-lived playback tickets.

Requests for server transcoding fall back to original-file delivery; TJXY does
not expose server-side HLS manifests or claim that an unsupported client codec
can decode those bytes.

### Jellyfin Media Player & Jellyfin Web (`/web/`)

Jellyfin Media Player 1.11 and newer loads a server-hosted Jellyfin Web client.
TJXY can mount an operator-supplied Jellyfin Web distribution at `/web/` while
keeping the TJXY application at `/app/` and the administrator UI at `/admin/`:

```bash
TJXY_ADMIN_DIST_DIR=admin/dist \
TJXY_JELLYFIN_WEB_DIST_DIR=/usr/share/jellyfin/web \
./target/release/tjxy-server
```

The configured directory must contain `index.html`. Jellyfin Web is GPL-2.0
licensed and is not bundled into TJXY's MIT-licensed release archives. For local
development, TJXY automatically mounts `data/jellyfin-web` when that directory
contains `index.html`; `TJXY_JELLYFIN_WEB_DIST_DIR` overrides this location.
When neither source is available, the server root continues to open `/app/`.
The current compatibility baseline is Jellyfin Web 10.11.11; newer client
releases need to be validated before changing the mounted distribution.
Jellyfin Media Player's native MPV path can play compatible MKV sources returned
by the server.

### Jellyfin Direct-Play Protocol Details

- Playback negotiation accepts optional or empty POST bodies and ignores
  client-specific query hints that Jellyfin model binding would ignore.
- Original-file endpoints accept Jellyfin's lowercase `/videos` and `/audio`
  forms, their optional container suffix, and authenticated requests without a
  `MediaSourceId` by selecting the first authorized playable source.
- A container suffix such as `stream.mp4` is only a route alias: it neither
  converts the file nor changes the response MIME type. Direct file delivery
  also applies when `static` is absent or `false`; ticket-only URLs retain an
  explicit ticket-bound media source. Transcoding-shaped query parameters on
  these progressive endpoints are accepted as compatibility hints while
  returning the original bytes and actual MIME type.
- Playback state reports accept a missing or null `PositionTicks` and interpret
  `MediaSourceId=ItemId` as the default media source. When `Playing`,
  `Progress`, or `Stopped` changes watch data, the server publishes
  `UserDataChanged` to that user; replayed events remain idempotent and do not
  emit another revision.

### Playback Preparation Wait Budget

Playback preparation has its own wait budget. `TJXY_PLAYBACK_WAIT_MS` defaults
to `15000` and accepts integers from `0` through `30000`. The budget covers
storage sync prerequisites, source indexing, probe queue time, and probe
execution within one `GET` or `POST /Items/{id}/PlaybackInfo` request. `0`
schedules work without waiting while still checking the current published result.
`TJXY_LAZY_WAIT_MS` continues to control ordinary lazy catalog work (default
`2500`, `0`–`30000`); it does not configure this playback budget or lengthen
playback event reporting.

- An already playable version is returned immediately while other eligible
  probes can continue. An explicit `MediaSourceId` waits only for that version;
  an item ID continues to mean the default selection. Only published, probed,
  visible sources with available locations are advertised, using local TJXY
  streaming routes.
- If preparation is still pending when the budget ends, `PlaybackInfo` returns
  HTTP `503`, `Retry-After: 2`, `Cache-Control: no-store`, and a preparation
  message. Terminal preparation failures also return `503` with a distinct
  sanitized message and no retry hint.
- A completed preparation with no usable source returns a `PlaybackInfo`
  response with `ErrorCode: NoCompatibleStream`. Successful responses omit
  `ErrorCode`.
- Durable work survives request cancellation or timeout; repeated requests join
  active work, and a fresh request reads the published result directly so an
  empty earlier result cannot hide a completed probe.
- HTTP waiting does not change the worker's own probe limits. Clients and
  reverse proxies must allow the selected wait time, and `Retry-After` does not
  guarantee that a third-party client retries automatically.

## Configuration & Operations

### Authentication, Passkeys & Reverse Proxy

- **Sessions:** server-issued sessions expire after 30 days by default; the
  explicit "remember me" option uses a 180-day server-side lifetime. Logout,
  credential changes, and administrator revocation invalidate sessions
  immediately.
- **Passwords & Passkeys:** new passwords must be at least 8 characters, and
  administrator password resets require a new password (Jellyfin clients sending
  `ResetPassword` without `NewPw` receive `400` naming `NewPw`). Registering a
  Passkey requires a session token and the current password; changing or
  resetting a password or disabling an account removes that user's passkeys.
  When enabled under **System settings**, users can sign in with a Passkey
  (username-first) or approve logins via QR code.
- **API keys:** API keys can only be listed, created, or revoked from an
  interactive administrator session.
- **Rate limiting & audit logs:** login attempts are limited per normalized
  account (10 failures in 15 minutes) and per client address (30 failures per
  minute), independent of the client-supplied `DeviceId`. Authentication events
  are written to the structured `tjxy_server::audit` log target without
  credentials.
- **Reverse proxies & Cloudflare:** behind a reverse proxy, set
  `TJXY_TRUSTED_PROXIES` to the proxy address or CIDR (for example
  `127.0.0.1`) so the client address is taken from `X-Forwarded-For`; unset, the
  peer address is used and every client behind the proxy shares one address
  budget. Behind Cloudflare, configure the reverse proxy to replace the
  connecting address with the real visitor address (for example OpenResty
  `real_ip_header CF-Connecting-IP` with Cloudflare's published ranges in
  `set_real_ip_from`).
- **Setup proxy headers & legacy auth:** during first-run setup, forwarded proxy
  headers are rejected unless `TJXY_SETUP_TRUST_PROXY=true` is explicitly
  configured; keep `/Setup/*` on a loopback-only path whenever possible. Legacy
  query-string API-key authentication is controlled with
  `TJXY_LEGACY_QUERY_TOKEN=true|false`, while header-based legacy authentication
  remains controlled separately by `TJXY_LEGACY_AUTH`.

### Scanning, Storage, Database & Cache Tuning

- **Scan concurrency:** background scans default to
  `TJXY_SCAN_CONCURRENCY=auto`. Pending work, CPU, available memory, database
  latency, and foreground request latency control admission between 1 and 8
  concurrent jobs. Expansion is gradual while shrinking lets active jobs
  finish; queues of at most 32 items stay serial. Background media parsing is
  capped at 1–4 slots with a separate foreground reserve. Set
  `TJXY_SCAN_CONCURRENCY=1` for serial admission, or `2`–`8` for a fixed target
  bound (fixed mode still applies pressure protection, and unavailable host
  samples fall back to `1`). Restart after changing this setting. SQLite writes
  remain serialized.
- **Refresh interval & watchers:** `TJXY_MEDIA_REFRESH_INTERVAL_SECONDS`
  defaults to `3600` (hourly; `0` disables periodic refresh, max `2592000`).
  Real-time filesystem watching defaults to `TJXY_FILESYSTEM_REALTIME=true`.
  The watcher combines duplicate paths and normally submits changes after 500 ms of quiet.
  During continuous writes it flushes after 2 seconds or 2,048 distinct paths. If the watcher
  misses events during an index rebuild, overflows, or fails to process a batch, the server
  schedules account validation when the index is ready. Failed submissions retry automatically
  with delays increasing from 1 to 30 seconds.
- **Incremental validation & revisions:** unchanged storage observations do not
  advance catalog revisions or a directory's children revision and stop emitting
  duplicate change events; only new, modified, moved, restored, or removed
  children advance them. A source rebuild whose manifest matches the active
  publication reuses it instead of re-indexing and re-resolving metadata.
  Enqueueing a newer `ResolveMetadata` revision removes the item's older
  `Pending` jobs, and queue maintenance drains stale `Pending` jobs (5,000 per
  pass).
- **Path confinement:** `TJXY_LOCAL_REFERENCE_ROOT` fences absolute local
  references such as STRM targets to one absolute directory; leave it unset to
  keep the file system root, and set it to the media mount in production so a
  library file cannot point at other files on the host.
  `TJXY_MEDIA_BROWSER_ROOTS` (or the `MediaBrowserRoots` field in
  `/Admin/System/Settings`) can restrict which host directories are browsable
  in the administrator folder picker.
- **Database pool & storage admission:** the database pool defaults to 20
  connections with a 10-second acquire timeout; adjust with
  `TJXY_DATABASE_MAX_CONNECTIONS` (`2`–`200`) and
  `TJXY_DATABASE_ACQUIRE_TIMEOUT_SECONDS` (`1`–`300`), keeping the total below
  PostgreSQL `max_connections` shared with other applications. PostgreSQL
  sessions end transactions left idle for 60 seconds, and the work-notification
  listener uses its own connection outside the pool. Foreground media reads hold
  a storage admission slot only while the upstream connection is established and
  wait at most 5 seconds before answering `503` with `Retry-After`.
- **Optional Redis read cache:** controlled via `TJXY_REDIS_MODE` (`auto`
  default for local endpoints, `enabled`, or `disabled`), `TJXY_REDIS_URL`
  (default `redis://127.0.0.1:6379`), `TJXY_REDIS_KEY_PREFIX` (`tjxy`),
  `TJXY_REDIS_CONNECT_TIMEOUT_MS` (`200`), `TJXY_REDIS_HOME_TTL_SECONDS`
  (`300`), `TJXY_REDIS_ITEM_TTL_SECONDS` (`1800`), and
  `TJXY_REDIS_EMPTY_TTL_SECONDS` (`3`).
- **AI admission limits:** optionally override defaults with
  `TJXY_AI_REQUESTS_PER_MINUTE` (default `10`, `1`–`1000`),
  `TJXY_AI_MAX_CONCURRENT_STREAMS` (default `8`, `1`–`1000`),
  `TJXY_AI_MAX_CONCURRENT_STREAMS_PER_USER` (default `2`, `1`–`100`), and
  `TJXY_AI_DAILY_QUOTA` (default `100`, `1`–`100000`).

### Work History Retention & Database Maintenance

Work completed by the running version is retained for 7 days by default. Set
`TJXY_WORK_HISTORY_RETENTION_DAYS` from `1` through `3650`, or set
`TJXY_WORK_HISTORY_RETENTION_ENABLED=false` to suspend retention.

- Issuing a playback ticket reclaims up to 32 expired tickets from that login session.
  Separate daily session maintenance removes up to 2,000 tickets that expired at least
  180 days ago. Viewing history and referenced login sessions stay intact without blocking
  cleanup of other old sessions.
- The retention worker enrolls terminal work left by earlier versions in
  batches of up to 1,000, then clears at most 100 jobs per short transaction.
- Retired publications are re-enrolled with their job's original completion
  time, including publications compacted by older versions. Active references
  and live work dependencies prevent purging; deleting expired projections never
  removes media files.
- PostgreSQL and SQLite keep the work-claim index limited to `Pending` and
  `Running` jobs. Because PostgreSQL replaces this index inside the migration
  transaction, the first startup after upgrading can take longer on a large work
  history. Legacy processed outbox rows are removed in bounded background
  batches; failed storage events are kept for 7 days after becoming dead
  letters.
- Deleting rows does not immediately shrink existing database files. After a
  large history cleanup, run `VACUUM (ANALYZE)` during normal operations;
  reclaiming file system space requires a planned maintenance window for
  `VACUUM FULL` or an online tool such as `pg_repack`.

## Native Installation

Native builds require Rust 1.88 or newer, Node.js 22.12 or newer, pnpm 10
(`corepack enable` uses the version pinned in `admin/package.json`), and the
prepared frontend dependencies. Docker is additionally required when native
TJXY uses managed PostgreSQL.

Use the launcher for a guided local installation:

```bash
./tjxy-setup --runtime local --database external --media /path/to/media
```

To let the launcher provision PostgreSQL in Docker while TJXY runs natively:

```bash
./tjxy-setup \
  --runtime local \
  --database postgres \
  --media /path/to/media \
  --postgres-port 5433
```

For a manual build:

```bash
pnpm --dir admin run build
cargo build --release --locked -p tjxy-server --bin tjxy-server
TJXY_ADMIN_DIST_DIR=admin/dist ./target/release/tjxy-server
```

Local builds report product version `0.0.0`. To stamp a build manually, pass the
same version to both build pipelines:

```bash
VITE_TJXY_VERSION=0.2.0 pnpm --dir admin run build
TJXY_BUILD_VERSION=0.2.0 cargo build --release --locked -p tjxy-server --bin tjxy-server
```

Optionally set `VITE_TJXY_COMMIT` to show the build commit hash on the
administrator About page. The release workflow injects its validated release
version and commit automatically.

Complete setup at `http://127.0.0.1:8096/setup/`. The installation manifest is
stored at the platform configuration path by default; set `TJXY_CONFIG_FILE` to
use an explicit location.

## Linux Release Archive

[GitHub Releases](https://github.com/youtonghy/TJXY/releases) provide
`linux-x86_64-gnu` and `linux-aarch64-gnu` archives for systems with glibc 2.35
or newer. The archives include the web assets, server, and TUI, so they do not
require a Rust or Node.js toolchain.

```bash
sha256sum -c --ignore-missing SHA256SUMS
tar -xzf tjxy-v0.0.13-linux-x86_64-gnu.tar.gz
cd tjxy-v0.0.13-linux-x86_64-gnu
./tjxy
```

The terminal console can start, stop, restart, and inspect the bundled server.
Press `g` to switch between English and Chinese.

## First-Run Setup

Before an installation manifest exists, TJXY serves only the setup application.
The wizard configures branding, database access when required, network settings,
and the initial administrator. After completion:

- `/app/` serves the ordinary media client;
- `/admin/` serves the administrator console;
- `/health/ready` reports application and database readiness; and
- setup URLs redirect to the installed application.

A completed configuration contains the installation identity and database
endpoint. Do not reuse the same `tjxy.toml` when switching between native and
Docker runtimes or between managed and external databases. `tjxy-setup` detects
this situation and requires a new `--config-dir` instead of silently rewriting
an installation.

## Build from Source

Source builds are for maintainers. They require Node.js 22.12 or newer, pnpm 10,
prepared frontend dependencies in `admin/node_modules`, and Rust 1.88 or newer
when compiling the server. HeroUI Pro is a licensed build dependency. Store
`HEROUI_KEY` as a GitHub Actions repository secret before publishing a release.
For a local source build, install it without committing the key:

```bash
cd admin
HEROUI_KEY="<your-key>" pnpm dlx hpsetup@latest --auto
pnpm run build
cd ..
```

Note that running `pnpm install` resets `admin/node_modules/@heroui-pro/react/dist`,
and `hpsetup` updates `@heroui-pro/react` to latest unless pinned to the
version in `admin/pnpm-lock.yaml` (as the `Release` workflow does).

The `Release` workflow uses `HEROUI_KEY` only while producing `admin/dist`; the
published image and Linux archives already contain the built frontend, so the
secret is never needed on a deployment host. To build Docker from the checkout
instead of pulling GHCR, omit `--image` and `TJXY_IMAGE`:

```bash
./tjxy-setup --runtime docker --database postgres --media /path/to/media
```

The `.github/workflows/release.yml` workflow publishes both scheduled nightly
pre-releases and manual releases from `main`:

- **Nightly pre-release:** runs daily at 04:00 Asia/Taipei and publishes tag
  `vYYYYMMDD` when `main` has new commits since the previous automatic
  pre-release.
- **Manual release:** open **Actions > Release > Run workflow** and enter a
  semantic version such as `0.2.0` or `v0.2.0` (or leave it empty to trigger the
  nightly check immediately). CI builds the pinned `main` commit and creates the
  tag, GitHub pre-release with Linux archives and `SHA256SUMS`, and the
  multi-platform GHCR image (`<version>` and `latest`).

## Development

The backend is a Rust 2024 workspace built on Axum and SeaORM. The frontend uses
React 19, HeroUI v3, Tailwind CSS v4, and Vite.

```bash
# Frontend
pnpm --dir admin run typecheck
pnpm --dir admin run lint
pnpm --dir admin test --run
pnpm --dir admin run build

# Rust workspace (pinned CI toolchain)
cargo +1.88.0 test --workspace --locked -- --test-threads=2
cargo +1.88.0 clippy --workspace --all-targets --locked -- -D warnings
cargo +1.88.0 fmt --all -- --check
```

Database tests use SQLite by default. Set `TJXY_TEST_DATABASE_URL` to a
disposable PostgreSQL or MySQL instance when running cross-database contracts.
Each test creates an isolated database or schema.

Managed setup PostgreSQL connections require TLS by default. Set
`TJXY_SETUP_POSTGRES_TLS` to `disable`, `prefer`, or `require` when the managed
database is supplied through environment variables. The bundled Compose stack
uses `disable` only for PostgreSQL traffic confined to its private Docker
network; externally reachable databases should keep the default `require`.

## Documentation

- [API compatibility matrix](docs/api-parity.md)
- [Theme development](docs/themes.md)
- [Implementation plan](PLAN.md)
- [Chinese README / 中文说明](README.zh-CN.md)

## License

TJXY is licensed under the [MIT License](LICENSE).
