# apple-maps-mcp

Rust MCP server for Apple Maps. Opens Maps.app via URL schemes on macOS and answers geocoding, search, autocomplete, directions, and ETA queries — using the **Apple Maps Server API** when `APPLE_MAPS_AUTH_TOKEN` is set, or a **free OpenStreetMap (Nominatim) + OSRM** fallback when it is not.

## Tools (11)

- **URL-scheme (macOS Maps.app):** `open_in_maps_search`, `open_in_maps_address`, `open_in_maps_pin`, `open_in_maps_directions`, `open_maps_url`
- **Data (Apple Maps Server API -> OSM/OSRM fallback):** `geocode`, `reverse_geocode`, `search`, `search_autocomplete`, `directions`, `eta`

## Usage

### Direct stdio (default — recommended for macOS desktop MCP hosts)

```bash
# Default mode runs MCP over stdio directly
apple-maps-mcp
# Equivalent explicit subcommand:
apple-maps-mcp stdio
```

Example `~/.copilot/mcp-config.json` entry:

```json
{
  "mcpServers": {
    "apple-maps": {
      "command": "/usr/local/bin/apple-maps-mcp",
      "env": {
        "APPLE_MAPS_AUTH_TOKEN": ""
      }
    }
  }
}
```

### Streamable HTTP (optional — ideal for containers / remote data queries)

```bash
apple-maps-mcp serve     # http://127.0.0.1:3027/mcp
apple-maps-mcp proxy     # stdio proxy to APPLE_MAPS_HTTP (default http://127.0.0.1:3027/mcp)
```

`GET /health` returns `{"ok": true, "apple_token_configured": true|false}`.

## Environment Variables

| Variable | Default | Purpose |
| --- | --- | --- |
| `APPLE_MAPS_AUTH_TOKEN` | _(unset)_ | Signed Apple MapKit JWT. When unset, data tools fall back to Nominatim/OSRM. |
| `APPLE_MAPS_BIND` | `127.0.0.1:3027` | Bind address for `serve` mode |
| `APPLE_MAPS_HTTP` | `http://127.0.0.1:3027/mcp` | Upstream URL for `proxy` mode |
| `APPLE_MAPS_HEALTH_URL` | `http://127.0.0.1:3027/health` | Healthcheck URL |
| `APPLE_MAPS_ALLOWED_HOSTS` | `localhost,127.0.0.1,::1` | Allowed `Host` header values in `serve` mode |

## Security

- `APPLE_MAPS_AUTH_TOKEN` and exchanged access tokens are never logged and are scrubbed from error responses.
- URL-scheme parameters are percent-encoded; `/usr/bin/open` is executed directly without a shell and enforces a strict URL prefix allowlist (`maps://`, `https://maps.apple.com/`, `http://maps.apple.com/`).
