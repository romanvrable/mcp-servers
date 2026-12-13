# xbox-shelf

Read-only single-service Rust MCP server for Xbox Store catalog lookups, PC/Console Game Pass membership, Xbox Disc-to-Digital matching, and Xbox Live account library history.

## Tools

| Tool | Auth required? | Purpose |
| --- | --- | --- |
| `xbox_catalog` | None | Look up a game (`product_id` or `query`) or batch of up to 25 `titles` on Microsoft's DisplayCatalog + Game Pass SIGL feeds. Returns `product_id`, official `title`, `publisher`, `play_anywhere` (`XPA`), `in_pc_game_pass`, `in_console_game_pass`, `platforms`, and `console_generations`. |
| `xbox_disc_to_digital` | None (OAuth optional) | Match one `title` or up to 50 `titles` (e.g. from `steam-shelf`'s `steam_wishlist`) against a local `XBOX_D2D_DATASET` JSON file, enriched with live Xbox Store `play_anywhere`, Game Pass flags, and (if signed in) `played_on_xbox`. |
| `xbox_library` | One-time OAuth | Query your signed-in Xbox Live account's TitleHub played game history and achievement progress (`status`, `check`, `recent`, `list`, `search`). |

Every `xbox_disc_to_digital` result includes an explicit disclaimer: physical disc conversion varies by publisher opt-in, disc edition, and region, and requires keeping the qualifying Xbox One or Xbox Series X disc. `xbox_library` reflects games launched on Xbox Console or the Windows Xbox App (unplayed digital purchases do not appear in TitleHub until launched).

## One-time Xbox Live OAuth (`xbox_library`)

By default `xbox-shelf` uses OpenXbox's pre-approved Desktop App client ID (`388ea51c-0b25-4029-aae2-17df49d23905`, redirect `http://localhost:8080/auth/callback`) — no Azure Portal registration or client secret is needed unless you set `XBOX_CLIENT_ID` / `XBOX_CLIENT_SECRET` / `XBOX_REDIRECT_URI` yourself.

**Option A — Interactive browser on your workstation (auto-syncs into the running container):**
```bash
xbox-shelf auth --sync-container xbox-shelf
```

**Option B — From any browser / remote machine (headless container):**
```bash
# 1. Print the Microsoft login URL:
docker exec xbox-shelf xbox-shelf auth --print-url

# 2. Sign in with your Xbox Microsoft account; when redirected to localhost:8080/auth/callback?code=...,
#    copy the URL from the browser address bar and pass it in:
docker exec xbox-shelf xbox-shelf auth --code 'http://localhost:8080/auth/callback?code=...'
```

Tokens are saved with mode `0600` in `/var/cache/xbox-shelf/tokens.json` (on the persistent `xbox-shelf-cache` volume) and refresh automatically.

## Run

```bash
export XBOX_MARKET=AT                       # optional, default US (e.g. AT, DE, US)
export XBOX_LANGUAGES=en-US                 # optional, default en-US
export XBOX_D2D_DATASET=/path/to/d2d.json   # optional user-supplied D2D JSON list
xbox-shelf serve                            # http://127.0.0.1:3023/mcp
```

`GET /health` returns `{"ok": true, "dataset_present": true|false}` without calling Microsoft APIs.

### Client Config

```json
{
  "mcpServers": {
    "xbox-shelf": {
      "type": "http",
      "url": "http://127.0.0.1:3023/mcp"
    }
  }
}
```

For stdio-only MCP clients, point them at the built-in proxy (`XBOX_SHELF_HTTP` defaults to `http://127.0.0.1:3023/mcp`):

```bash
xbox-shelf stdio
```

## Dataset Format (`XBOX_D2D_DATASET`)

Copy `data/xbox-d2d.example.json`:

```json
{
  "source": "user-supplied",
  "retrieved": "2026-11-21",
  "titles": [
    {
      "name": "Hot Wheels Monster Trucks: Stunt Mayhem",
      "verdict": "converts",
      "play_anywhere": true,
      "notes": "optional"
    },
    {
      "name": "Armored Core VI: Fires of Rubicon",
      "verdict": "does_not_convert"
    }
  ]
}
```

Supported `verdict` values: `converts` (default when omitted), `does_not_convert`, `edition_dependent`, `unconfirmed`. Do not commit scraped third-party lists to git.
