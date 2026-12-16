# Codex instructions

Follow [AGENTS.md](AGENTS.md) for repository guides, verification commands, and session wrap-up rules.

Build cleanup:

- Once Rust/desktop testing (`apps/desktop`) is finished, delete `apps/desktop/target` (e.g., `cargo clean --manifest-path apps/desktop/Cargo.toml` or remove `apps/desktop/target`) so multi-GB build artifacts do not remain on disk.
