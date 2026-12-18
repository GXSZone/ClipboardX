cask "clipboardx" do
  arch arm: "aarch64", intel: "x86_64"

  version "0.8.18"
  sha256 arm:   "f80375595213bf02391867b4016ff7d2acc0aadee566d27596d542d1dd2858fa",
         intel: "20935b8dad749137c8b034b51e2cad75ea5bff758393347486503bcaafc394c5"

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
