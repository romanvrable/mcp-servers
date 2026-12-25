# freshrss-mcp

Read-only MCP access to FreshRSS through its [Google Reader API](https://freshrss.github.io/FreshRSS/en/developers/06_GoogleReader_API.html).

| Tool | Behavior |
| --- | --- |
| `freshrss_list_subscriptions` | List feeds and their categories, including feed IDs such as `feed/42`. |
| `freshrss_unread_counts` | Get the total unread count and counts by stream, including feeds and categories. |
| `freshrss_list_articles` | Browse the latest articles with an optional `feed_id` and `filter` (`all`, `unread`, `starred`). `limit` defaults to 20 (max 100). Reuse the returned `continuation` with the same filter and feed ID to get the next page. |
| `freshrss_get_article` | Get one article by `article_id`, including up to 16,000 characters of its stored HTML. May be an excerpt. |

No tool subscribes to feeds, changes read/starred state, or fetches article links. Feed titles, article content, and links are untrusted data.

## Configuration

Enable **Allow API access** in FreshRSS's Authentication settings and set an **API password** in your FreshRSS profile. Supply these variables to the `serve` process:

| Variable | Value |
| --- | --- |
| `FRESHRSS_URL` | Your base URL (`https://rss.example.com`) or Google Reader endpoint (`https://rss.example.com/api/greader.php`). Subdirectory installs work too. |
| `FRESHRSS_USERNAME` | FreshRSS username, not the email address unless that is your username. |
| `FRESHRSS_API_PASSWORD` | The separate API password, injected via a secret manager or process environment. |

Use a URL reachable directly from the server. Browser-only gateways such as Cloudflare Access redirects cannot authenticate this client; use your private LAN or VPN URL instead. HTTPS is required outside loopback unless you explicitly opt into cleartext with `FRESHRSS_ALLOW_HTTP=1`.

## Run locally

From the workspace root, after setting the variables above:

```sh
cargo build --release -p freshrss-mcp --locked
./target/release/freshrss-mcp serve
```

Connect your MCP client to `http://127.0.0.1:3027/mcp` on the same machine. For a stdio client, set its command to the binary with `stdio` as the argument. The proxy forwards requests to the HTTP service without needing FreshRSS credentials.

Optional settings: `FRESHRSS_MCP_BIND` (default `127.0.0.1:3027`), `FRESHRSS_MCP_ALLOWED_HOSTS` (comma-separated HTTP host allowlist, default `localhost,127.0.0.1,::1`), `FRESHRSS_MCP_HTTP` (stdio proxy target), and `FRESHRSS_MCP_HEALTH_URL` (target for the `healthcheck` command). `/health` checks that the MCP process is running, not that it can authenticate to FreshRSS.

The HTTP listener does not authenticate MCP callers. Keep it on loopback or a private container network, or put it behind authenticated ingress you control.

## Docker

```sh
docker build -f crates/freshrss-mcp/Dockerfile -t freshrss-mcp:local .
docker run --rm -p 127.0.0.1:3027:3027 \
  -e FRESHRSS_URL -e FRESHRSS_USERNAME -e FRESHRSS_API_PASSWORD \
  freshrss-mcp:local
```
