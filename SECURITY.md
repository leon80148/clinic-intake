# Security Policy

## Security Architecture Overview

`clinic-intake` is designed to process sensitive pre-visit clinical questionnaires with defense-in-depth safeguards:

1. **Dual-Port Network Isolation**
   - Patient-facing intake endpoints listen on `:5410`.
   - Staff LAN dashboard & admin settings listen on a separate router/port (`:5411`).
   - `:5411` actively rejects requests carrying Cloudflare proxy headers (`CF-Connecting-IP`, `CF-Ray`) with `403 Forbidden`, and must never be exposed through a public tunnel or reverse proxy.
2. **Fail-Closed PHI Scrubbing**
   - Patient identifiers (names, national ID numbers, mobile/landline numbers, email addresses) are scrubbed before payloads are sent to external LLM endpoints.
   - If verification detects residual PHI, AI calls are aborted and the server falls back safely to deterministic clinical rules.
3. **Cryptographic Protections**
   - Identity matching uses keyed HMAC-SHA256 (`INTAKE_HASH_SECRET`) with constant-time/domain-separated comparison.
   - Staff passwords are stored as Argon2id hashes (`clinic-intake hash-password`).
   - Runtime secret overrides saved in `intake.app_settings` (AI keys, SMTP/SMS/LINE tokens) are encrypted at rest with AES-256-GCM.
   - Session tokens and feedback tokens are stored hashed (`SHA-256`) and transmitted via `HttpOnly` cookies or one-time links.
4. **Automatic Data Retention**
   - Patient intake sessions expire automatically after `INTAKE_RETENTION_DAYS` (clamped between 7 and 90 days, default 30).

---

## Production Hardening Checklist

Before going live in a clinic:
- Generate a strong `INTAKE_HASH_SECRET` (at least 32 random bytes / 64 hex chars).
- Set `NODE_ENV=production` and `COOKIE_SECURE=true` when serving `:5410` over HTTPS.
- Restrict `:5411` via host firewall to your clinic LAN subnet only; never bind `:5411` to a public tunnel.
- Use a dedicated least-privilege PostgreSQL role (e.g., `intake_app`) rather than `postgres` superuser.
- Keep `.env` out of version control and protect host disk backups.

---

## Reporting a Vulnerability

**Please do NOT open a public GitHub issue for suspected security vulnerabilities.**

Instead, please report security issues privately using **GitHub Security Advisories** ("Report a vulnerability" in the repository's **Security** tab), or contact the repository maintainer directly with:
- A clear description of the vulnerability and potential impact
- Steps to reproduce or proof-of-concept request
- Affected commit/version and deployment mode (`standalone`, `http`, or `vision_pg`)

We will acknowledge receipt promptly, investigate, and coordinate a fix before public disclosure.
