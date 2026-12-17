cask "clipboardx" do
  arch arm: "aarch64", intel: "x86_64"

  version "0.8.15"
  sha256 arm:   "1a91163dbcbd0e056685f4c5bb129b257365b906c0678f5a14dde47d563cdcf7",
         intel: "523090f28ddbc2b4e3f9cd02e26e9be03462859a69b3f694feb7a00bddd21dec"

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
