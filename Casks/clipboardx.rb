cask "clipboardx" do
  arch arm: "aarch64", intel: "x86_64"

  version "0.8.21"
  sha256 arm:   "c5b322bf7b72b0c3fac375a80b6997120c9061931ae563227bcb3efe504e4430",
         intel: "588628400b28d6a4808cc716f126741a390a36c2733cb9c589e3f992c2deb433"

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
