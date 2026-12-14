# Contributing to bitcoindtop

Bug reports, ideas and pull requests are welcome. This page says how to build bitcoindtop, which checks a change has to pass, and how changes are made. For a security problem, don't open an issue: report it privately, as the README's *Security* section says.

## Reporting a bug

Open an issue with the bitcoindtop version (`bitcoindtop --version`), the Bitcoin Core version, the terminal and whether it runs over SSH or in tmux, and what you saw. A log helps: run with `--debug` and attach the lines around the problem. The log never holds passwords or cookies, but it does hold peer addresses unless you also pass `--hide-addresses`; look it over before posting. For a drawing problem, a screenshot taken with `--hide-addresses`, or the same screen in `--demo`, is the quickest way to show it.

## Building

bitcoindtop runs on Linux. It also builds on macOS, so it can be developed there: the readings of `/proc` and `/sys` are Linux only, and their panels stay hidden elsewhere.

```sh
cargo build
cargo run -- --demo
```

`--demo` draws every screen from a simulated node, so most changes can be tried without a node. The Rust version is the one in `Cargo.toml` (`rust-version`) or later.

For the static release binary, add the musl target and build for it:

```sh
rustup target add aarch64-unknown-linux-musl
cargo build --locked --release --target aarch64-unknown-linux-musl
```

## The checks

CI runs these on every pull request that touches code; run them before you push:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps
cargo test --locked
cargo test --locked --release
cargo deny --locked check
cargo audit
cargo audit --file fuzz/Cargo.lock
cargo package --locked
```

- **Lints:** `unsafe` code is forbidden, every item needs a doc comment (private ones too), and clippy refuses `unwrap`, `expect`, `panic`, unchecked casts and indexing outside tests. `clippy.toml` refuses the calls that would break a security rule: running programs, listening sockets, unbounded reads, creating files outside the log. An `allow` needs a comment saying why.
- **Tests in release too:** overflow checks stay on in release builds, and some tests depend on timing; both profiles must pass.
- **Snapshots:** every screen is drawn at many sizes and compared with `tests/snapshots/` ([insta](https://insta.rs)). A change to a screen changes its snapshots: review them with `cargo insta review`, or read the `.snap.new` files beside them, and commit the ones that are right.
- **`rustix`** may be used only in `src/io.rs`, `src/log/file.rs`, `src/main.rs`, `src/system.rs` and `src/ui/term/tty.rs`; CI fails on any other file.
- **Linux targets:** on macOS, `cargo clippy --locked --all-targets --target aarch64-unknown-linux-musl -- -D warnings` checks the Linux-only code, which the host build skips.
- **Regtest:** `tests/regtest.rs` runs against a real Bitcoin Core on regtest when `BITCOIN_BIN` names a directory with `bitcoind` and `bitcoin-cli`, and is skipped otherwise. CI runs it on the oldest and the newest supported releases:

  ```sh
  BITCOIN_BIN=/path/to/bitcoin-31.0/bin cargo test --locked --test regtest -- --nocapture
  ```

- **Fuzzing:** the `fuzz` directory is a crate of its own, built with the nightly compiler by [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz). `cargo check --locked --all-targets` inside it must pass; a weekly workflow runs every target.

## Making a change

- Start from `main`, one topic per pull request, small enough to review; it is merged with a merge commit once CI passes. Say what the change does and why; screenshots from `--demo --hide-addresses` help for anything on screen. `--demo` keeps working after every change.
- A change to a parser, the network, files, secrets or dependencies comes with what keeps it safe: a size limit and a test one byte over it, a fuzz target for a new parser, and the reason for a new crate (below).
- **Read-only, always:** bitcoindtop never changes the node. A new RPC method must be read-only and goes on the allowlist in `src/rpc/`; the README's `rpcwhitelist` lines are generated from it, and a test keeps them equal, so update the README in the same pull request.
- **Outside input is bounded:** anything read from the node, the network, a file or the terminal has a size limit in `src/limits.rs` and a test one byte over it, its text is sanitised before it is drawn or logged, and a new parser gets a fuzz target (below).
- **Dependencies:** few, with default features off. A new crate needs a reason in the pull request and the crates it brings with it; `deny.toml` lists the licences allowed and the build scripts allowed to run, by hash.
- **Errors are never dropped:** a fallible call returns a typed error with its context, which is propagated or logged.
- **Comments say why:** every module starts with a `//!` comment saying what it is for; non-obvious code explains its reason.
- **Release notes:** say in the pull request what a user would notice; it goes into the next release's notes.

### A new fuzz target

1. Add `fuzz/fuzz_targets/<name>.rs`, feeding the bytes to the parser and asserting what must hold of anything it accepts.
2. Add its `[[bin]]` entry to `fuzz/Cargo.toml`.

Run it with `cargo +nightly fuzz run <name>` from the repository root. A crash it finds becomes a unit test next to the parser.

## Licence

Contributions are under the MIT licence of the project ([LICENSE](LICENSE)).
