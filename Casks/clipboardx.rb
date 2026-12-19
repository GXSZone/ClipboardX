cask "clipboardx" do
  arch arm: "aarch64", intel: "x86_64"

  version "0.8.20"
  sha256 arm:   "1c41e6ccb7e28eea4cb8997f71849b561b1b48cb32e0b064e14914d80b12990f",
         intel: "465324cc22963ab3a4edf7bbdaa6fd7cca741a27699b3501212a9ae7b757afcb"

  url "https://github.com/GXSZone/ClipboardX/releases/download/v#{version}/clipboardx-macos-#{arch}.zip"
  name "ClipboardX"
  desc "Offline clipboard manager and account vault"
  homepage "https://clipboardx.pages.dev/"

  livecheck do
    url :url
    strategy :github_latest
  end

  auto_updates true
  conflicts_with cask: "clipboardx@beta"
  depends_on macos: :ventura

  app "ClipboardX.app"

  uninstall quit: "dev.clipboardx.app"

  zap launchctl: "ClipboardX",
      trash:     [
        "~/Library/Application Support/ClipboardX",
        "~/Library/Caches/dev.clipboardx.app",
        "~/Library/Preferences/dev.clipboardx.app.plist",
        "~/Library/Saved Application State/dev.clipboardx.app.savedState",
      ]
end
