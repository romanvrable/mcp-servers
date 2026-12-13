# epic-shelf

Read-only single-service Rust MCP server for Epic Games Store weekly free promotions and Epic Games account owned library checks.

## Tools

| Tool | Auth required? | Purpose |
| --- | --- | --- |
| `epic_free_games` | None | Fetch current (`free_now`) and upcoming (`upcoming`) free giveaway games on the Epic Games Store for a given `country` and `locale`, cached on disk for 30 minutes. |
| `epic_owns` | One-time OAuth | Check a single `name` or batch of up to 50 `names` (e.g. from `steam-shelf`'s `steam_wishlist`) against your Epic Games owned library (`owned`, `neither`, `ambiguous`, `batch`) using sequel- and DLC-safe matching. |
| `epic_library` | One-time OAuth | Inspect your signed-in Epic Games account library (`status`, `list`, `search`) with `offset` + `limit` pagination (default 50, max 200). |

Owned library items are resolved through Epic's `library-service` and per-namespace `catalog/api/shared/namespace/{ns}/bulk/items` endpoints, filtering out DLCs/addons (`mainGameItem`), Unreal Engine marketplace assets (`ue`), audience markers, and consumables so only base games are indexed.

## One-time Epic Games OAuth (`epic_owns` / `epic_library`)

By default `epic-shelf` uses the standard Epic Games Launcher OAuth client (`EPIC_CLIENT_ID` / `EPIC_CLIENT_SECRET` can override defaults if needed).

```bash
# 1. Print the Epic Games sign-in URL:
epic-shelf auth --print-url

# 2. Open the URL in any browser and sign in to Epic Games.
#    Epic redirects to a JSON page containing `"authorizationCode": "..."`.
#    Pass the full JSON response, redirect URL, or raw authorizationCode:
epic-shelf auth --code '{"redirectUrl":"...","authorizationCode":"..."}'

# Optional: also copy tokens.json (mode 0600) into a running Docker container:
epic-shelf auth --code '{"authorizationCode":"..."}' --sync-container epic-shelf
```

Tokens are saved atomically with mode `0600` at `${EPIC_SHELF_CACHE}/tokens.json` (or `EPIC_TOKEN_PATH`). While `epic-shelf serve` is running, a background refresh task checks `tokens.json` every 3 hours and refreshes the `eg1` session before expiry so long-running containers stay authenticated.

## Run

```bash
export EPIC_COUNTRY=AT          # optional, default AT (2-letter ISO country)
export EPIC_LOCALE=en-US        # optional, default en-US
epic-shelf serve                # http://127.0.0.1:3025/mcp
```

`GET /health` returns `{"ok": true, "epic_authenticated": true|false}` without making network calls.

### Client Config (Copilot CLI / MCP HTTP)

```json
{
  "mcpServers": {
    "epic-shelf": {
      "type": "http",
      "url": "http://127.0.0.1:3025/mcp"
    }
  }
}
```

For clients that require stdio, point them at the built-in proxy (`EPIC_SHELF_HTTP` defaults to `http://127.0.0.1:3025/mcp`):

```bash
epic-shelf stdio
```
