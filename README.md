# mcp-servers

A consolidated, OS-agnostic Rust Cargo workspace containing single-service [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) servers. Each server compiles to its own standalone cross-platform binary (Linux, Windows, macOS) and container image so every external integration stays isolated, auditable, and independently deployable.

## Servers

| Crate | Default Port | Transport | Summary |
| --- | --- | --- | --- |
| [`steam-shelf`](crates/steam-shelf) | `3022` | Streamable HTTP + stdio proxy | Read-only Steam owned-games and wishlist MCP |
| [`xbox-shelf`](crates/xbox-shelf) | `3023` | Streamable HTTP + stdio proxy | Read-only Xbox Store catalog, Game Pass, Disc-to-Digital, and Xbox Live TitleHub library MCP |
| [`gog-shelf`](crates/gog-shelf) | `3024` | Streamable HTTP + stdio proxy | Read-only GOG catalog, owned library, and wishlist MCP |
| [`epic-shelf`](crates/epic-shelf) | `3025` | Streamable HTTP + stdio proxy | Read-only Epic Games Store free promotions and owned library MCP |
| [`hltb-shelf`](crates/hltb-shelf) | `3026` | Streamable HTTP + stdio proxy | Read-only HowLongToBeat completion-time MCP |
| [`freshrss-mcp`](crates/freshrss-mcp) | `3027` | Streamable HTTP + stdio proxy | FreshRSS browsing with opt-in feed organization and article updates |

Shared infrastructure (atomic disk cache with TTL, stdio-to-HTTP MCP proxy, graceful shutdown, healthcheck, cross-platform browser launch, tracing, and text truncation) lives in [`crates/mcp-common`](crates/mcp-common).

## Building & Testing

Requires Rust (edition 2024; CI tests on Linux, Windows, and macOS).

```bash
# Build all servers
cargo build --release --workspace

# Build a single server
cargo build --release -p steam-shelf

# Format, lint, and test everything
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Docker Images

All servers build from the workspace root using their per-crate `Dockerfile`:

```bash
docker build -f crates/steam-shelf/Dockerfile -t steam-shelf:local .
docker build -f crates/xbox-shelf/Dockerfile -t xbox-shelf:local .
docker build -f crates/gog-shelf/Dockerfile -t gog-shelf:local .
docker build -f crates/epic-shelf/Dockerfile -t epic-shelf:local .
docker build -f crates/hltb-shelf/Dockerfile -t hltb-shelf:local .
docker build -f crates/freshrss-mcp/Dockerfile -t freshrss-mcp:local .
```

Prebuilt `linux/amd64` images can be published to GitHub Container Registry (`ghcr.io/romanvrable/<crate>`) via the [Docker workflow](.github/workflows/docker.yml).

## Client Configuration Example

### Streamable HTTP (e.g. GitHub Copilot CLI `~/.copilot/mcp-config.json`)

```json
{
  "mcpServers": {
    "steam-shelf": { "type": "http", "url": "http://127.0.0.1:3022/mcp" },
    "xbox-shelf":  { "type": "http", "url": "http://127.0.0.1:3023/mcp" },
    "gog-shelf":   { "type": "http", "url": "http://127.0.0.1:3024/mcp" },
    "epic-shelf":  { "type": "http", "url": "http://127.0.0.1:3025/mcp" },
    "hltb-shelf":  { "type": "http", "url": "http://127.0.0.1:3026/mcp" },
    "freshrss-mcp": { "type": "http", "url": "http://127.0.0.1:3027/mcp" }
  }
}
```

For stdio-only MCP hosts, each binary also provides a `stdio` subcommand that proxies to the running HTTP server without receiving service credentials.

See each crate's `README.md` for full tool documentation, environment variables, and OAuth setup steps.

## License

[MIT](LICENSE)
