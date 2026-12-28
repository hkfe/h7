# Made by .github/scripts/packages.py for each release: do not edit by hand.
class H7 < Formula
  desc "Terminal UI and server for the coding agents you already use"
  homepage "https://github.com/hkfe/h7"
  version "0.5.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/hkfe/h7/releases/download/v0.5.0/h7-0.5.0-aarch64-apple-darwin.tar.gz"
      sha256 "4238794ae91a2224599cd5fe4b9c0eba0a83214dde57b4daef46ec05dcb0a23d"
    end
    on_intel do
      url "https://github.com/hkfe/h7/releases/download/v0.5.0/h7-0.5.0-x86_64-apple-darwin.tar.gz"
      sha256 "47a046f39d6fa2b965b42a5843148cf02ce0efd119df92df3e3558125ce37c02"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/hkfe/h7/releases/download/v0.5.0/h7-0.5.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "d43128884d7845c61fd969a17110aa4513c98f4f271d06cbbde83a64429268ea"
    end
    on_intel do
      url "https://github.com/hkfe/h7/releases/download/v0.5.0/h7-0.5.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "451c8991184dda01dfcc968dc65fdf9fddf9a444cdf2ad3a4f4ec2974c3d7e15"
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
