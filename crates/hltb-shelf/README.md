# hltb-shelf

Read-only single-service Rust MCP server for HowLongToBeat game completion times (`main_story_hours`, `main_extra_hours`, `completionist_hours`, `all_styles_hours`). Requires zero authentication or API keys.

## Tools

| Tool | Auth required? | Purpose |
| --- | --- | --- |
| `hltb_lookup` | None | Look up a single game (`query`) or batch of up to 25 game `titles` (for example from a wishlist or sale). Uses sequel- and DLC-safe title matching so sequels (e.g. *Hades II*) are never substituted for an original title (*Hades*). |
| `hltb_game` | None | Fetch the full HowLongToBeat entry for a numeric `game_id`, including Steam App ID, platforms, release year, review score, completion times, and optional `summary`. |

Every response includes a concise note reminding callers that completion times are community averages in hours, not guarantees. Search and game detail responses are cached on disk for 7 days.

## Run

```bash
hltb-shelf serve     # http://127.0.0.1:3026/mcp
```

`GET /health` returns `{"ok": true}` without calling HowLongToBeat.

### Environment Variables

| Variable | Default | Container default |
| --- | --- | --- |
| `HLTB_SHELF_BIND` | `127.0.0.1:3026` | `0.0.0.0:3026` |
| `HLTB_SHELF_HTTP` | `http://127.0.0.1:3026/mcp` | `http://127.0.0.1:3026/mcp` |
| `HLTB_SHELF_HEALTH_URL` | `http://127.0.0.1:3026/health` | `http://127.0.0.1:3026/health` |
| `HLTB_SHELF_ALLOWED_HOSTS` | `localhost,127.0.0.1,::1` | `localhost,127.0.0.1,::1,hltb-shelf` |
| `HLTB_SHELF_CACHE` | `cache` | `/var/cache/hltb-shelf` |

### Client Config

```json
{
  "mcpServers": {
    "hltb-shelf": {
      "type": "http",
      "url": "http://127.0.0.1:3026/mcp"
    }
  }
}
```

For clients that require stdio, point them at the built-in proxy (`HLTB_SHELF_HTTP` defaults to `http://127.0.0.1:3026/mcp`):

```bash
hltb-shelf stdio
```
