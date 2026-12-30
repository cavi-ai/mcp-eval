# typed: false
# frozen_string_literal: true

# Validated against distribution/release.json by scripts/distribution/verify.mjs.
class Mcpeval < Formula
  desc "Privacy-preserving MCP friction capture and deterministic evaluation"
  homepage "https://github.com/cavi-ai/mcp-eval"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/cavi-ai/mcp-eval/releases/download/v0.11.0/mcpeval-aarch64-apple-darwin.tar.gz"
      sha256 "bad5c68aced3b87166d6c783c6784f22ae9b8ce0561a8f7e2951cdaec280613a"
    end
    on_intel do
      url "https://github.com/cavi-ai/mcp-eval/releases/download/v0.11.0/mcpeval-x86_64-apple-darwin.tar.gz"
      sha256 "1634c6f3f9f71d5371f3714fab66e40a8fda10dffb7d52fabc7c67da645e8dbd"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/cavi-ai/mcp-eval/releases/download/v0.11.0/mcpeval-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "0c162dde9226092584d4e811df0f979f44c53054389986db33bb4edb5ce1af10"
    end
    on_intel do
      url "https://github.com/cavi-ai/mcp-eval/releases/download/v0.11.0/mcpeval-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "651dc091cd2974a463cc9e3d59603039831fdb01f807104f3bb17fb5c00e1063"
    end
  end

  def install
    bin.install "mcpeval"
    bin.install "mcpeval-demo"
  end

  test do
    assert_match "mcpeval 0.11.0", shell_output("#{bin}/mcpeval --version")
    assert_predicate bin/"mcpeval-demo", :executable?
  end
end
