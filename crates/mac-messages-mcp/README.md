# mac-messages-mcp

Rust MCP server for interacting with the macOS Messages app (`~/Library/Messages/chat.db`, AddressBook contacts, and AppleScript message delivery). Rewritten in Rust from the Python [`carterlasalle/mac_messages_mcp`](https://github.com/carterlasalle/mac_messages_mcp) project with zero Python runtime dependencies and bundled SQLite.

## Features

- **Read recent messages** with full `attributedBody` Apple typedstream decoding (macOS Ventura+) and group chat name mapping
- **Contact resolution** across both top-level and `Sources/*/AddressBook-v22.abcddb` databases (phone numbers, email handles, and nicknames) with token-based fuzzy matching and `contact:N` disambiguation
- **Fuzzy message search** across recent history
- **Smart message sending** via AppleScript (iMessage with automatic SMS/RCS fallback for phone numbers, plus group chat support)
- **iMessage availability lookup** and **Full Disk Access diagnostics**
- **MCP Resources**: `messages://recent/{hours}` and `messages://contact/{contact}/{hours}`

## Tools (9)

| Tool | Purpose |
| --- | --- |
| `tool_get_recent_messages` | Read recent messages (`hours`, optional `contact` or `contact:N`) |
| `tool_send_message` | Send a message (`recipient`, `message`, optional `group_chat`) |
| `tool_find_contact` | Fuzzy-search AddressBook contacts by name or nickname |
| `tool_check_db_access` | Diagnose `~/Library/Messages/chat.db` permissions & schema |
| `tool_check_contacts` | Summarize cached AddressBook contacts |
| `tool_check_addressbook` | Diagnose AddressBook database permissions & schema |
| `tool_get_chats` | List named group chats with their chat IDs |
| `tool_check_imessage_availability` | Check if a phone number or email has iMessage history |
| `tool_fuzzy_search_messages` | Fuzzy-search recent message content (`search_term`, `hours`, `threshold`) |

## Prerequisites (macOS)

Grant **Full Disk Access** (`System Settings -> Privacy & Security -> Full Disk Access`) to the host terminal or MCP client executing `mac-messages-mcp`, and allow Automation control of **Messages.app** when sending messages.

## Usage

### Direct stdio (default)

```bash
mac-messages-mcp
# or explicitly:
mac-messages-mcp stdio
```

Example `~/.copilot/mcp-config.json` entry:

```json
{
  "mcpServers": {
    "mac-messages": {
      "command": "/usr/local/bin/mac-messages-mcp"
    }
  }
}
```

### Streamable HTTP (optional)

```bash
mac-messages-mcp serve     # http://127.0.0.1:3028/mcp
mac-messages-mcp proxy     # stdio proxy to MAC_MESSAGES_HTTP
```

## Environment Variables

| Variable | Default | Purpose |
| --- | --- | --- |
| `MAC_MESSAGES_DB_PATH` | `~/Library/Messages/chat.db` | Override Messages SQLite path |
| `MAC_ADDRESSBOOK_ROOT` | `~/Library/Application Support/AddressBook` | Override AddressBook root directory |
| `MAC_MESSAGES_BIND` | `127.0.0.1:3028` | Bind address for `serve` mode |
| `MAC_MESSAGES_HTTP` | `http://127.0.0.1:3028/mcp` | Upstream URL for `proxy` mode |
| `MAC_MESSAGES_HEALTH_URL` | `http://127.0.0.1:3028/health` | Healthcheck URL |
| `MAC_MESSAGES_ALLOWED_HOSTS` | `localhost,127.0.0.1,::1` | Allowed `Host` header values in `serve` mode |
