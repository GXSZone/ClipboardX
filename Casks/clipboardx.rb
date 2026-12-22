cask "clipboardx" do
  arch arm: "aarch64", intel: "x86_64"

  version "0.8.24"
  sha256 arm:   "8c6c2baf2518ab6bc3d6102f299dea2e2e6c1cfb4cc0b0092c4adf0486514749",
         intel: "b409155460130b1765ea4f0efd9d4c71e4bc9e6b5a2a64f73c34582143a4c1c6"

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
