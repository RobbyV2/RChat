cask "rchat" do
  version "{{VERSION}}"
  sha256 "{{DMG_SHA256}}"

  url "{{DMG_URL}}"
  name "RChat"
  desc "Anonymous Material chat"
  homepage "https://github.com/{{REPO}}"

  auto_updates true
  depends_on macos: ">= :big_sur"

  app "RChat.app"

  # Keep account keys, local messages and server databases, even on an explicit zap.
  zap trash: [
    "~/Library/Caches/io.github.robbyv2.rchat",
    "~/Library/Saved Application State/io.github.robbyv2.rchat.savedState",
  ]
end
