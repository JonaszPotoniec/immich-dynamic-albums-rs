# immich-dynamic-albums

Keeps Immich albums in sync with search rules. A rewrite of
[kvalev/immich-dynamic-albums](https://github.com/kvalev/immich-dynamic-albums) in Rust, built on the
`filter` object of `POST /api/search/metadata`, so every album is a single server-side query.

Requires Immich 3.2 or newer.

## Configuration

Albums are described in TOML. A full example is in [`albums.example.toml`](albums.example.toml), the
schema in [`albums.schema.json`](albums.schema.json) (`immich-dynamic-albums schema` prints it).

```toml
[sync]
interval = "24h"
start_delay = "2m"
concurrency = 4
prune = true

[[album]]
name = "Me and her"
match.people = { all = ["Me", "abd50b9e-e499-4dbd-8b23-cec844a148a5"] }
```

All fields of `match` are combined with AND:

| field | example | Immich filter |
|---|---|---|
| `people` | `{ all = [...], any = [...], none = [...], exact = true }` | `personIds` |
| `tags` | `{ any = ["Family/Trips"] }` | `tagIds` |
| `albums` | `{ none = ["Screenshots"] }` | `albumIds` |
| `country`, `state`, `city` | `"Japan"` or `["Thailand", "Laos"]` | `.in` |
| `path`, `filename`, `description` | `{ contains = "x" }`, `starts_with`, `ends_with`, `like` | `originalPath`, `originalFileName`, `description` |
| `favorite` | `true` | `isFavorite` |
| `type` | `"image"`, `"video"` | `type` |
| `taken` | `{ from = 2024-06-01, to = 2024-06-03 }` (inclusive, UTC) | `takenAt` |
| `rating` | `{ min = 4, max = 5 }` | `rating` |
| `visibility` | `["timeline", "archive"]` (default) | `visibility` |
| `any` | list of rules, at least one must match | `or` |
| `raw` | any other `SearchFilter` fields | passed through |

People, tags and albums can be given by name or by id. `people.exact` keeps only assets where the
recognised people are exactly the ones in `all`.

An album is found by name and created when missing. With `prune = true` assets that no longer match
are removed from it. Albums removed from the config are left untouched. The config is re-read
before every sync.

## Running

```yaml
services:
  immich-dynamic-albums:
    image: ghcr.io/jonaszpotoniec/immich-dynamic-albums-rs:latest
    restart: unless-stopped
    volumes:
      - ./albums.toml:/config/albums.toml:ro
    environment:
      IMMICH_URL: http://immich_server:2283
      IMMICH_API_KEY: ${DYNAMIC_ALBUMS_API_KEY}
    depends_on:
      immich-server:
        condition: service_healthy
```

| variable | default |
|---|---|
| `CONFIG_FILE` | `/config/albums.toml` |
| `IMMICH_URL` | `http://immich_server:2283` |
| `IMMICH_API_KEY` / `IMMICH_API_KEY_FILE` | required |
| `DRY_RUN` | `false` |
| `HEALTH_FILE` | `/tmp/last-success` |
| `RUST_LOG` | `info` |

Commands: `--once`, `--dry-run`, `check`, `schema`, `healthcheck --max-age 25h`.
