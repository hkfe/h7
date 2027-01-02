# Made by .github/scripts/packages.py for each release: do not edit by hand.
class H7 < Formula
  desc "Terminal UI and server for the coding agents you already use"
  homepage "https://github.com/hkfe/h7"
  version "0.6.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/hkfe/h7/releases/download/v0.6.0/h7-0.6.0-aarch64-apple-darwin.tar.gz"
      sha256 "82f1d2df6d420c8d9e6dd2a7fdffec375242f4435b73d033c5675cf1c7ca030f"
    end
    on_intel do
      url "https://github.com/hkfe/h7/releases/download/v0.6.0/h7-0.6.0-x86_64-apple-darwin.tar.gz"
      sha256 "3e5296947d70f30f6b2919b5689856df96ad26911268aeb1b11acaecb397fe3f"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/hkfe/h7/releases/download/v0.6.0/h7-0.6.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "f6b7d6d3c8f5ee904a2fb98739d44746919b3ef9a65f1fbc4cd0b891d9c55c3b"
    end
    on_intel do
      url "https://github.com/hkfe/h7/releases/download/v0.6.0/h7-0.6.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "87570f7c86ae627540bea0973ae6a3ceef4d2bfeafe3f9232b2d0394d370729d"
    end
  end

  def install
    # h7 finds h7-server, h7pkg/ and h7up/ next to itself.
    libexec.install Dir["*"]
    (libexec/"packaged-by").write "brew\n"
    bin.install_symlink libexec/"h7", libexec/"h7-server"
  end

  def caveats
    <<~EOS
      h7 runs the agent CLI you already use: Claude Code (claude) by
      default, or Codex, Gemini CLI or OpenCode once turned on in
      config.toml. It needs at least one installed and signed in, and
      Python 3.9 or newer to install plugins. Update it with: brew upgrade h7
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/h7-server --version")
  end
end
