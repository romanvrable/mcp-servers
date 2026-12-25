# freshrss-mcp

MCP access to FreshRSS through its [Google Reader API](https://freshrss.github.io/FreshRSS/en/developers/06_GoogleReader_API.html). The server is read-only by default.

| Tool | Behavior |
| --- | --- |
| `freshrss_list_subscriptions` | List feeds and their categories, including feed IDs such as `feed/42`. |
| `freshrss_list_taxonomy` | List all categories, including empty ones, and article labels separately. |
| `freshrss_unread_counts` | Get the total unread count and counts by stream, including feeds and categories. |
| `freshrss_list_articles` | Browse articles, optionally scoped to one `feed_id`, `category`, or `label`. `filter` can be `all`, `unread`, or `starred`. `limit` defaults to 20 (max 100). Reuse `continuation` with the same scope and filter. Paging is not a snapshot: start again after changing a filtered stream. |
| `freshrss_get_article` | Get one article by `article_id`, including up to 16,000 characters of its stored HTML. May be an excerpt. |

When `FRESHRSS_MCP_ENABLE_WRITES=1`:

| Tool | Behavior |
| --- | --- |
| `freshrss_subscribe_feed` | Add one explicit public HTTP(S) feed URL, optionally with a title and category. `create_if_missing` permits creating the named category. Already-subscribed feeds are not edited. |
| `freshrss_move_feed` | Move one `feed_id` to a category. `create_if_missing` permits creating the folder. A feed can only belong to one category. |
| `freshrss_rename_feed` | Change a subscription's title without changing its source or category. |
| `freshrss_rename_category` | Rename a non-default category, keeping its feeds. This does not rename an article label. |
| `freshrss_set_article_state` | Set `read` and/or `starred` on up to 25 explicit `article_ids`. Use `false` to mark unread or unstar; omitted flags stay unchanged. |
| `freshrss_set_article_label` | Apply/remove a label (`applied: true/false`) on up to 25 explicit `article_ids`. New labels require `create_if_missing`. |

Writes verify the result from FreshRSS and can report partial or unverified outcomes; do not blindly retry those. Unknown article IDs are skipped and reported. Unsubscribe, folder/label deletion, whole-stream mark-read, OPML, and private feed destinations are not exposed. The MCP does not fetch article links. Feed titles, article content, and links are untrusted data.

## Configuration

Enable **Allow API access** in FreshRSS's Authentication settings and set an **API password** in your FreshRSS profile. Supply these variables to the `serve` process:

| Variable | Value |
| --- | --- |
| `FRESHRSS_URL` | Your base URL (`https://rss.example.com`) or Google Reader endpoint (`https://rss.example.com/api/greader.php`). Subdirectory installs work too. |
| `FRESHRSS_USERNAME` | FreshRSS username, not the email address unless that is your username. |
| `FRESHRSS_API_PASSWORD` | The separate API password, injected via a secret manager or process environment. |
| `FRESHRSS_MCP_ENABLE_WRITES` | `0` (default) keeps all write tools unavailable; `1` enables them. |
| `FRESHRSS_MCP_DEFAULT_CATEGORY` | Displayed name of the default category; defaults to `Uncategorized`. Set this for localized accounts so the rename tool can protect the correct folder. |

Use a URL reachable directly from the server. Browser-only gateways such as Cloudflare Access redirects cannot authenticate this client; use your private LAN or VPN URL instead. HTTPS is required outside loopback unless you explicitly opt into cleartext with `FRESHRSS_ALLOW_HTTP=1`.

## Run locally

From the workspace root, after setting the variables above:

```sh
cargo build --release -p freshrss-mcp --locked
./target/release/freshrss-mcp serve
```

Connect your MCP client to `http://127.0.0.1:3027/mcp` on the same machine. For a stdio client, set its command to the binary with `stdio` as the argument. The proxy forwards requests to the HTTP service without needing FreshRSS credentials.

Optional settings: `FRESHRSS_MCP_BIND` (default `127.0.0.1:3027`), `FRESHRSS_MCP_ALLOWED_HOSTS` (comma-separated HTTP host allowlist, default `localhost,127.0.0.1,::1`), `FRESHRSS_MCP_HTTP` (stdio proxy target), and `FRESHRSS_MCP_HEALTH_URL` (target for the `healthcheck` command). `/health` checks that the MCP process is running, not that it can authenticate to FreshRSS.

The HTTP listener does not authenticate MCP callers. Keep it on loopback or a private container network, or put it behind authenticated ingress you control. Before enabling writes, limit the MCP app to the agents that should be allowed to change the account. FreshRSS fetches the subscription; keep its own private-address and redirect checks enabled.

## Docker

```sh
docker build -f crates/freshrss-mcp/Dockerfile -t freshrss-mcp:local .
docker run --rm -p 127.0.0.1:3027:3027 \
  -e FRESHRSS_URL -e FRESHRSS_USERNAME -e FRESHRSS_API_PASSWORD \
  freshrss-mcp:local
```
