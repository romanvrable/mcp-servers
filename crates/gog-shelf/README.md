# gog-shelf

Read-only single-service Rust MCP server for GOG.com store catalog searches, owned game library lookups, and wishlist cross-referencing.

## Tools

| Tool | Auth required? | Purpose |
| --- | --- | --- |
| `gog_catalog` | None | Search `catalog.gog.com/v1/catalog` for a single `query` or batch of up to 25 `titles`. Returns `id`, `title`, `slug`, `store_url`, `product_type`, `final_price`, `base_price`, `discount_percent`, `operating_systems`, `developers`, and `publishers`. |
| `gog_owns` | One-time OAuth | Check a `product_id`, single `name`, or batch of up to 50 `names` against your owned GOG library and GOG wishlist (`owned`, `wishlisted`, `neither`, `ambiguous`, `batch`). |
| `gog_library` | One-time OAuth (`status` works anytime) | Query your signed-in GOG account (`status`, `owned`, `wishlist`, `search`) with `offset` + `limit` pagination (default `50`, max `200`). |

## One-time GOG Galaxy OAuth (`gog_owns` / `gog_library`)

By default `gog-shelf` uses the public GOG Galaxy client credentials (override via `GOG_CLIENT_ID` / `GOG_CLIENT_SECRET` if desired).

```bash
# 1. Print the GOG sign-in URL:
gog-shelf auth --print-url

# 2. Sign in with your GOG account in a browser; when redirected to
#    https://embed.gog.com/on_login_success?origin=client&code=...,
#    copy the URL from the browser address bar and exchange it:
gog-shelf auth --code 'https://embed.gog.com/on_login_success?origin=client&code=...'

# Optional: also copy tokens.json (mode 0600) into a running container:
gog-shelf auth --code 'https://embed.gog.com/on_login_success?origin=client&code=...' --sync-container gog-shelf
```

Or run directly inside the container:

```bash
docker exec gog-shelf gog-shelf auth --print-url
docker exec gog-shelf gog-shelf auth --code 'https://embed.gog.com/on_login_success?origin=client&code=...'
```

Tokens are saved atomically with mode `0600` in `{GOG_SHELF_CACHE}/tokens.json` (or `GOG_TOKEN_PATH`) and refresh automatically.

## Run

```bash
export GOG_COUNTRY=AT                     # optional, default AT (2-letter ISO country)
export GOG_CURRENCY=EUR                   # optional, default EUR (3-letter ISO currency)
export GOG_LOCALE=en-US                   # optional, default en-US
export GOG_SHELF_CACHE=/path/to/cache     # optional, default ./cache
gog-shelf serve                           # http://127.0.0.1:3024/mcp
```

`GET /health` returns `{"ok": true, "gog_authenticated": true|false}` without making network calls.

### Client Config (Copilot CLI / MCP HTTP)

```json
{
  "mcpServers": {
    "gog-shelf": {
      "type": "http",
      "url": "http://127.0.0.1:3024/mcp"
    }
  }
}
```

For clients that require stdio, point them at the built-in proxy (`GOG_SHELF_HTTP` defaults to `http://127.0.0.1:3024/mcp`):

```bash
gog-shelf stdio
```
