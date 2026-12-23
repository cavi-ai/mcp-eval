# typed: false
# frozen_string_literal: true

# Validated against distribution/release.json by scripts/distribution/verify.mjs.
class Mcpeval < Formula
  desc "Privacy-preserving MCP friction capture and deterministic evaluation"
  homepage "https://github.com/cavi-ai/mcp-eval"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/cavi-ai/mcp-eval/releases/download/v0.10.0/mcpeval-aarch64-apple-darwin.tar.gz"
      sha256 "42e3b37fb7fd07b0a4d8eaa8cab16a6af29fe0cc21eeb06a369415a3d307ce9a"
    end
    on_intel do
      url "https://github.com/cavi-ai/mcp-eval/releases/download/v0.10.0/mcpeval-x86_64-apple-darwin.tar.gz"
      sha256 "ae3f17505fef863a45b36a209255a4bc27229574c6745b985428256074f94b1d"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/cavi-ai/mcp-eval/releases/download/v0.10.0/mcpeval-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "a11fa37df7887cc4398975e20ca37b360653475730c7443a4fbd1c027d0d660d"
    end
    on_intel do
      url "https://github.com/cavi-ai/mcp-eval/releases/download/v0.10.0/mcpeval-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "038b3657df7e37fd2510afa6e2b19f09737f901596c9ddd94557f909c7529f10"
    end
  end

  def install
    bin.install "mcpeval"
    bin.install "mcpeval-demo"
  end

  test do
    assert_match "mcpeval 0.10.0", shell_output("#{bin}/mcpeval --version")
    assert_predicate bin/"mcpeval-demo", :executable?
  end
end
