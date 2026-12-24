# Made by .github/scripts/packages.py for each release: do not edit by hand.
class H7 < Formula
  desc "Terminal UI and server for Claude Code"
  homepage "https://github.com/hkfe/h7"
  version "0.4.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/hkfe/h7/releases/download/v0.4.0/h7-0.4.0-aarch64-apple-darwin.tar.gz"
      sha256 "cf0a0f4fd95ee4cbf3d2aef1fc1eea0bea4adf0ac6c9d1b3f6c6284f2e3673bd"
    end
    on_intel do
      url "https://github.com/hkfe/h7/releases/download/v0.4.0/h7-0.4.0-x86_64-apple-darwin.tar.gz"
      sha256 "4063f68b91ed3e3b60b2528f56674b069e1bbba3834a44e2011f99fd089414dd"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/hkfe/h7/releases/download/v0.4.0/h7-0.4.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "2732f2f818b1c2f427f8dceb0209eea981af2bf0a37648ccb4f2641b8ccac9bf"
    end
    on_intel do
      url "https://github.com/hkfe/h7/releases/download/v0.4.0/h7-0.4.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "2103d74514822737d11d157310d7ecd4e9f5791d77b08845e4f16896196e08ee"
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
      h7 needs Claude Code (claude) on your PATH, and Python 3.9 or newer
      to install plugins. Update it with: brew upgrade h7
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/h7-server --version")
  end
end
