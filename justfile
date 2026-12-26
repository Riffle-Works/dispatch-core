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
# The tests that write them live in the binary; `--bin` skips building every
# other test target, `--workspace` keeps the features (and so the cache) that
# `just check` builds with.
generate:
    UPDATE_GENERATED=1 cargo test --workspace --bin dispatch-core --locked generated
