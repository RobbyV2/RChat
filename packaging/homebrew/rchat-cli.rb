class RchatCli < Formula
  desc "Command-line client for RChat instances"
  homepage "https://github.com/{{REPO}}"
  version "{{VERSION}}"
  license "MIT"

  on_macos do
    url "{{CLI_MAC_URL}}"
    sha256 "{{CLI_MAC_SHA256}}"
  end

  on_linux do
    if Hardware::CPU.arm?
      url "{{CLI_LINUX_ARM64_URL}}"
      sha256 "{{CLI_LINUX_ARM64_SHA256}}"
    else
      url "{{CLI_LINUX_X64_URL}}"
      sha256 "{{CLI_LINUX_X64_SHA256}}"
    end
  end

  def install
    bin.install "rchat-cli"
    man1.install Dir["man/*.1"]
    bash_completion.install "completions/rchat-cli.bash" => "rchat-cli"
    zsh_completion.install "completions/_rchat-cli"
    fish_completion.install "completions/rchat-cli.fish"
  end

  test do
    assert_match "rchat-cli", shell_output("#{bin}/rchat-cli --help")
  end
end
