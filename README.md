# Klinx

Klinx shows what a [Clinker](https://github.com/rustpunk/clinker) pipeline does
to its records and lets you change it through forms or YAML. The browser client
is in [`web/`](web/README.md) and is served by `klinx-server`.

This repository also holds the older desktop IDE for authoring [Clinker](https://github.com/rustpunk/clinker)
YAML pipeline configurations. It is a [Dioxus](https://dioxuslabs.com) 0.7
application that runs as a native desktop app (`wry` webview) on Linux, macOS,
and Windows.

Klinx provides a visual pipeline canvas, a node inspector, a YAML editor with
CXL syntax support, schema and provenance panels, a git version-control mode,
and a bundled gallery of starter pipeline templates.

## Workspace layout

```
klinx/
  crates/
    klinx/        the IDE binary (Dioxus desktop)
    klinx-core/   pipeline views, field lineage and YAML editing
    klinx-api/    workspace and compile messages
    klinx-git/    git VCS abstraction (CLI-based, future gix upgrade path)
    klinx-server/ Linux workspace server (see docs/server.md)
  web/            browser client (React and TypeScript)
```

## Engine crates come from Clinker via a git pin

The workspace pins all eight Clinker dependencies to `da29b5ae4` in
[`Cargo.toml`](Cargo.toml). These are `cxl`, `clinker-core-types`,
`clinker-plan`, `clinker-exec`, `clinker-record`, `clinker-schema`,
`clinker-channel` and `clinker-lineage`.

The first build fetches that commit from the public Clinker repository, so the
initial `cargo build` needs network access. Subsequent builds use the cached
checkout. Bumping the engine surface means bumping the `rev` in the workspace
`Cargo.toml` `[workspace.dependencies]` block.

## Prerequisites

- Rust 1.91 (pinned in `rust-toolchain.toml`; `clippy` and `rustfmt` components).
- The Dioxus CLI:

  ```bash
  cargo install dioxus-cli
  ```

- For the desktop target on Linux: WebKitGTK and GTK3 development packages
  (`libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libxdo-dev` on Debian/Ubuntu).

## Running

```bash
# Desktop target — native wry webview (default platform per Dioxus.toml)
dx serve --package klinx --platform desktop
```

The browser client has end-to-end tests in `web/tests`. The desktop app has none:
the `wry` desktop webview cannot be driven by Playwright or similar headless
browser tools. Correctness validation relies on the cargo test suite and manual
exploratory testing against the desktop build.

## Checks

The CI gauntlet (`.github/workflows/ci.yml`):

```bash
cargo fmt --all --check
cargo clippy --workspace -- -D warnings
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

## License

MIT. See [LICENSE](LICENSE).
