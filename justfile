# What CI runs. `just check` is the whole gate.

default: check

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

lint:
    cargo clippy --workspace --all-targets --locked -- -D warnings

test:
    cargo test --workspace --locked

check: fmt-check lint test

# Rewrite the generated schema and command reference after an API change.
generate:
    UPDATE_GENERATED=1 cargo test --workspace --locked generated
