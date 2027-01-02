# Made by .github/scripts/packages.py for each release: do not edit by hand.
class H7 < Formula
  desc "Terminal UI and server for the coding agents you already use"
  homepage "https://github.com/hkfe/h7"
  version "0.6.1"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/hkfe/h7/releases/download/v0.6.1/h7-0.6.1-aarch64-apple-darwin.tar.gz"
      sha256 "c3a796ae37e4d7ee6c89dfd2a2584007119b1feead240fb831957b0e0e65d0ca"
    end
    on_intel do
      url "https://github.com/hkfe/h7/releases/download/v0.6.1/h7-0.6.1-x86_64-apple-darwin.tar.gz"
      sha256 "4c448e1adcd93029fb345c6f639582b35381af9002a3c168e1ee25f7d471e110"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/hkfe/h7/releases/download/v0.6.1/h7-0.6.1-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "94b911f94be3c3a2d1aeda6ab927a05cff79e481b3f256ee0c4f75511ddf8c8f"
    end
    on_intel do
      url "https://github.com/hkfe/h7/releases/download/v0.6.1/h7-0.6.1-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "8482502e351c0c2dbbdba740f372e6b0d0548a125d657e693f1b230c62c01fff"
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
