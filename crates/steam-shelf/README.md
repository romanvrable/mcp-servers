# steam-shelf

Read-only Steam MCP server for one Steam account. It answers Steam library and wishlist questions only:

- Is this game (or batch of titles) already in the owned-games list, or on the wishlist?
- What is on the wishlist (with paging/filtering so an agent can cross-check titles against a separate service such as `xbox-shelf`)?

It does not install, launch, trade, or edit the wishlist. `owned` means the appid was returned by Steam's `GetOwnedGames` with free-to-play excluded — not proof of purchase.

## Tools

| Tool | Purpose |
| --- | --- |
| `steam_owns` | `appid`, `name`, or batch `names` (up to 50). Returns `owned`, `wishlisted`, `neither`, `ambiguous`, or `batch`. |
| `steam_wishlist` | `list`, `missing_from_library`, `search`, or `count`, with `offset` + `limit` (default 50, max 200) and `next_offset`. |

## Getting `STEAM_API_KEY` and `STEAM_ID`

1. **User Web API Key (`STEAM_API_KEY`)**:
   - Sign in at <https://steamcommunity.com/dev/apikey> (requires Steam Guard Mobile Authenticator on the account).
   - Enter any domain name (for personal loopback use, `localhost` is fine) and register.
   - Copy the 32-character hex key. `steam-shelf` sends it only in the `x-webapi-key` HTTP header, never in URLs or logs.
2. **64-bit SteamID (`STEAM_ID`)**:
   - Open <https://store.steampowered.com/account/> while signed in.
   - Under your account heading, copy the 17-digit **Steam ID** (starts with `7656119...`).
3. **Profile / Wishlist visibility**:
   - At `Steam Profile -> Edit Profile -> Privacy Settings`, ensure **Game details** is readable if you rely on store wishlist fallback; `IPlayerService/GetOwnedGames` and `IWishlistService/GetWishlist` authenticate with your `x-webapi-key`.

## Run

```bash
export STEAM_API_KEY=...          # user Web API key, sent only as x-webapi-key
export STEAM_ID=...               # 17-digit SteamID64 of the key owner
steam-shelf serve                 # http://127.0.0.1:3022/mcp
```

`GET /health` returns `{"ok": true, "configured": true|false}` without calling Steam. If started before credentials are set, the server stays healthy and returns a clear setup message on tool calls instead of crash-looping.

### Client Config

For MCP hosts that support Streamable HTTP:

```json
{
  "mcpServers": {
    "steam-shelf": {
      "type": "http",
      "url": "http://127.0.0.1:3022/mcp"
    }
  }
}
```

For stdio-only MCP clients, point them at the built-in stdio proxy (which does not receive the API key):

```bash
steam-shelf stdio
```

The proxy expects `serve` to already be running. `STEAM_SHELF_HTTP` defaults to `http://127.0.0.1:3022/mcp`.

## Deploy

Run as a container published on loopback (`127.0.0.1:3022:3022`), with `STEAM_API_KEY` and `STEAM_ID` injected from the environment. Other containers on the same Docker network can reach `http://steam-shelf:3022/mcp` (`steam-shelf` is in `STEAM_SHELF_ALLOWED_HOSTS`).
