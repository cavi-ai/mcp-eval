# Installation

MCP Eval {{PRODUCT_VERSION}} ships the `mcpeval` and `mcpeval-demo` binaries. On Apple Silicon and Linux x64, use the CAVI Homebrew tap:

```sh
brew tap cavi-ai/tap https://cavi-ai.xyz/git/homebrew-tap.git
brew install cavi-ai/tap/mcpeval
```

On other platforms, install from crates.io with Rust and Cargo:

```sh
cargo install mcpeval --locked
```

Check the installed version:

```sh
mcpeval --version
```

The version command must print `mcpeval {{PRODUCT_VERSION}}`. Building from a checked-out release source works too:

```sh
cargo build --release
./target/release/mcpeval --version
```

Homebrew checks the archive against the SHA-256 pinned in the tap. The npm
package for 0.9.1 depends on release archives that are currently unavailable.

Set `MCPEVAL_HOME` when you want a capture root other than the default:

```sh
export MCPEVAL_HOME="$PWD/.mcp-eval"
```

When `MCPEVAL_HOME` is unset, MCP Eval uses `$HOME/.mcp-eval` if `HOME` is available. Keep this directory private. Records in its `store/` child are content-minimized, but you must manually review or remove free-form annotation notes before sharing any store files.

For HTTP transports, no extra runtime service is installed. `mcpeval shim-http` listens only on the explicit loopback socket you provide and forwards to the validated upstream endpoint for the life of that process.
