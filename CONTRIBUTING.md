# Contributing to Ringer

Bug reports and feature requests belong in [GitHub Issues](https://github.com/Gus-Eisen/ringer/issues).
Keep changes small and focused. If you are reporting a bug, include your operating system,
Ringer version (`ringer --version`), how you installed it, and steps to reproduce the problem.

## Build and test

With stable Rust (1.101 or newer for release path trimming):

```sh
git clone https://github.com/Gus-Eisen/ringer.git
cd ringer
cargo test --locked --all-targets
cargo build --locked --release
./target/release/ringer --version
```

CI runs on Linux and macOS for pull requests and main-branch pushes. Audio behavior and
terminal rendering also benefit from a targeted manual check on the affected platform.
If you change a dependency, commit the updated `Cargo.lock` as well.

Open a pull request with a description, any linked issue, and the checks you ran. Include
before/after screenshots when useful. Do not include unrelated changes, credentials, or
build artifacts. Version bumps and release tags are reserved for the release process in
[README.md](README.md#releasing).
