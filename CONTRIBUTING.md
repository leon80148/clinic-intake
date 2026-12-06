# Contributing to Clinic AI Pre-Visit Intake

Thank you for your interest in contributing! Whether you are fixing a bug, improving accessibility for patients, or adding an HIS integration adapter, your help is welcome.

---

## Development Prerequisites

- **Rust**: stable toolchain (`rustfmt`, `clippy` included)
- **Node.js & pnpm**: Node 22+ and `pnpm` 10+ (e.g., via `corepack enable`)
- **PostgreSQL** (optional for unit/integration tests, which use in-memory mock stores; required for live end-to-end server runs)

---

## Running Checks Locally

Every pull request must pass all Rust and frontend checks:

```bash
# Rust formatting, lints, and tests
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked

# Frontend typecheck, unit tests, and dual-bundle build
cd web
pnpm install --frozen-lockfile
pnpm lint
pnpm test
pnpm build && pnpm build:staff
```

---

## Adding a New HIS Integration

You have two options depending on your clinic's HIS:

1. **HTTP HIS Bridge (Recommended for proprietary / external HIS)**:
   - Implement the read-only JSON endpoints documented in [docs/HIS_ADAPTER_SPEC.md](./docs/HIS_ADAPTER_SPEC.md) in any language (see [examples/his_bridge_python/main.py](./examples/his_bridge_python/main.py)).
   - Run `clinic-intake` with `HIS_ADAPTER=http`.
2. **Native Rust `HisAdapter` Implementation**:
   - Implement the `HisAdapter` trait in `src/his/` and wire it into `HisMode` in `src/his/mod.rs` and `src/main.rs`.
   - Include unit/integration tests covering matching, disambiguation, and graceful degradation.

---

## Privacy & Pull Request Guidelines

- **Never commit real clinic or patient data**: Do not include real clinic names, internal LAN IP addresses, production domains, email addresses, API keys, `.env` files, or real patient records in code, tests, screenshots, or documentation.
- **Preserve fail-closed privacy guarantees**: Any change touching `src/privacy.rs`, `src/ai/`, or `src/security.rs` must keep PHI scrubbing and deterministic fallbacks intact with accompanying tests.
- Keep PRs focused and concise, with clear descriptions of the motivation and how the change was verified.
