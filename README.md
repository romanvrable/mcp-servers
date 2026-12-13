# mcp-servers

A consolidated Rust Cargo workspace containing single-service [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) servers. Each server compiles to its own standalone binary (and container image where applicable) so every external integration stays isolated, auditable, and independently deployable.

## Servers

| Crate | Default Port | Transport | Platform | Summary |
| --- | --- | --- | --- | --- |
| [`steam-shelf`](crates/steam-shelf) | `3022` | Streamable HTTP + stdio proxy | Cross-platform / Docker | Read-only Steam owned-games and wishlist MCP |
| [`xbox-shelf`](crates/xbox-shelf) | `3023` | Streamable HTTP + stdio proxy | Cross-platform / Docker | Read-only Xbox Store catalog, Game Pass, Disc-to-Digital, and Xbox Live TitleHub library MCP |
| [`gog-shelf`](crates/gog-shelf) | `3024` | Streamable HTTP + stdio proxy | Cross-platform / Docker | Read-only GOG catalog, owned library, and wishlist MCP |
| [`epic-shelf`](crates/epic-shelf) | `3025` | Streamable HTTP + stdio proxy | Cross-platform / Docker | Read-only Epic Games Store free promotions and owned library MCP |
| [`hltb-shelf`](crates/hltb-shelf) | `3026` | Streamable HTTP + stdio proxy | Cross-platform / Docker | Read-only HowLongToBeat completion-time MCP |
| [`apple-maps-mcp`](crates/apple-maps-mcp) | `3027` | Direct stdio (default) + Streamable HTTP | macOS (URL schemes) / Cross-platform (data API) | Apple Maps URL-scheme actions + Apple Maps Server API with free OpenStreetMap/OSRM fallback |
| [`mac-messages-mcp`](crates/mac-messages-mcp) | `3028` | Direct stdio (default) + Streamable HTTP | macOS | macOS Messages (`chat.db`, AddressBook resolution, `attributedBody` decoding, fuzzy search, AppleScript send) |

Shared infrastructure (atomic disk cache with TTL, stdio-to-HTTP MCP proxy, graceful shutdown, healthcheck, tracing, and text truncation) lives in [`crates/mcp-common`](crates/mcp-common).

## Building & Testing

Requires Rust (edition 2024; CI tests on Rust 1.100+).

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

All containerized servers build from the workspace root using their per-crate `Dockerfile`:

```bash
docker build -f crates/steam-shelf/Dockerfile -t steam-shelf:local .
docker build -f crates/xbox-shelf/Dockerfile -t xbox-shelf:local .
docker build -f crates/gog-shelf/Dockerfile -t gog-shelf:local .
docker build -f crates/epic-shelf/Dockerfile -t epic-shelf:local .
docker build -f crates/hltb-shelf/Dockerfile -t hltb-shelf:local .
docker build -f crates/apple-maps-mcp/Dockerfile -t apple-maps-mcp:local .
```

Prebuilt `linux/amd64` images can be published to GitHub Container Registry (`ghcr.io/romanvrable/<crate>`) via the [Docker workflow](.github/workflows/docker.yml).

## Client Configuration Examples

### Streamable HTTP (e.g. GitHub Copilot CLI `~/.copilot/mcp-config.json`)

```json
{
  "mcpServers": {
    "steam-shelf": { "type": "http", "url": "http://127.0.0.1:3022/mcp" },
    "xbox-shelf":  { "type": "http", "url": "http://127.0.0.1:3023/mcp" },
    "gog-shelf":   { "type": "http", "url": "http://127.0.0.1:3024/mcp" },
    "epic-shelf":  { "type": "http", "url": "http://127.0.0.1:3025/mcp" },
    "hltb-shelf":  { "type": "http", "url": "http://127.0.0.1:3026/mcp" }
  }
}
```

### Local macOS stdio

```json
{
  "mcpServers": {
    "apple-maps": {
      "command": "/usr/local/bin/apple-maps-mcp",
      "env": {
        "APPLE_MAPS_AUTH_TOKEN": ""
      }
    },
    "mac-messages": {
      "command": "/usr/local/bin/mac-messages-mcp"
    }
  }
}
```

See each crate's `README.md` for full tool documentation, environment variables, and OAuth setup steps.

## Acknowledgments

- `mac-messages-mcp` is a Rust rewrite inspired by [`carterlasalle/mac_messages_mcp`](https://github.com/carterlasalle/mac_messages_mcp) (MIT).

## License

[MIT](LICENSE)
