# Security Policy

## Reporting a vulnerability

**Do not open a public GitHub issue for security vulnerabilities.**

Report security issues privately:

- **Email:** See [CONTACT.md](CONTACT.md)
- **GitHub Private Vulnerability Reporting:** enabled in repository settings

Include:
- Description of the vulnerability
- Steps to reproduce
- Affected versions
- Potential impact

---

## Response expectations

| Timeline | What happens |
|----------|--------------|
| 48 hours | Acknowledgment of your report |
| 7 days | Initial assessment and severity classification |
| 30 days | Fix or mitigation for confirmed vulnerabilities |
| 90 days | Public disclosure (coordinated with reporter) |

We follow responsible disclosure. We will not take legal action against
researchers who report in good faith.

---

## Supported versions

| Version | Security patches |
|---------|-----------------|
| latest release | ✅ Yes |
| previous minor | ✅ Yes (for 90 days after new minor release) |
| older versions | ❌ No |

---

## Scope

In scope: the Aerini engine, server binary, Tauri desktop app, and official Docker image.

Out of scope: third-party services integrated via nodes (Slack, Stripe, etc.).

## Known limitations

Database connections are checked before they connect. Postgres connections dial the checked address in every TLS mode, and MySQL connections do so except with `ssl-mode=VERIFY_IDENTITY`. There the MySQL driver (sqlx 0.9) has no separate dial address and looks the host name up again, so an attacker who controls that name's DNS answers can redirect the connection to an internal address: the TLS handshake fails before credentials are sent, but the TCP connection attempt still reaches it. In the other MySQL modes no TLS server name is sent. Block outbound connections to private, loopback, link-local and cloud-metadata ranges with a host-level egress firewall if workflows from untrusted sources can run on a host. Every other outbound node, and `.wasm` plugin HTTP, checks the address again when it connects. See [docs/guide/security.md](docs/guide/security.md#ssrf-protection).
