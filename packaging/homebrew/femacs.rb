class Femacs < Formula
  desc "Command-line launchers (femacs, fe) for the Fe editor on macOS"
  homepage "https://femacs.com/"
  version "0.0.4"
  license "GPL-3.0-or-later"

  on_macos do
    on_arm do
      url "https://github.com/femacs/femacs/releases/download/v0.0.4/femacs-v0.0.4-aarch64-apple-darwin.tar.gz"
      sha256 "1f15440e59219cc27cd6527f489ec8bd9a44ad033504b390a166d8d7e7d0755a"
    end

    on_intel do
      url "https://github.com/femacs/femacs/releases/download/v0.0.4/femacs-v0.0.4-x86_64-apple-darwin.tar.gz"
      sha256 "f9f22b6be96fcf47cbd44f44403bc8a01c94036dd411bf028e09442f98475131"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/femacs/femacs/releases/download/v0.0.4/femacs-v0.0.4-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "337758dfc83c5975f952846a98b4ae2aa4f338e30bef1e281c2c160237abc4b6"
    end

    on_intel do
      url "https://github.com/femacs/femacs/releases/download/v0.0.4/femacs-v0.0.4-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "8947ed69dcf5855aaba92a98b4325eb2e0e2f5d120f8d69ee0fa3752135eb64d"
    end
  end

  def install
    bin.install "femacs", "fe"
  end

  test do
    assert_predicate bin/"femacs", :executable?
    assert_predicate bin/"fe", :executable?
    output = IO.popen([bin/"fe", "--help"], err: [:child, :out], &:read)
    assert_match(/Usage: fe|requires macOS|Fe\.app|Femacs\.app/, output)
  end
end
