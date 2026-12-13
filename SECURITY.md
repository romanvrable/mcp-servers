# Security Policy

## Reporting a Vulnerability

Please do not open a public issue for security vulnerabilities. Use GitHub's private vulnerability reporting feature:

<https://github.com/romanvrable/mcp-servers/security/advisories/new>

Include a clear description of the issue, the affected crate, and reproduction steps.

## Security Posture

- Credentials and API tokens are read from environment variables or mode-`0600` token files and are never logged or embedded in URLs.
- All HTTP servers enforce explicit `Host` allowlists via `rmcp` Streamable HTTP configuration.
- Every server is read-only against its upstream API and exposes a credential-free `stdio` proxy subcommand.
