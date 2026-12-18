cask "clipboardx" do
  arch arm: "aarch64", intel: "x86_64"

  version "0.8.17"
  sha256 arm:   "d65d3d13e0525ddd1e144f88801431f4e121c13238484be54b0bbcd7479f4f10",
         intel: "834a0542166e3c67ab64b56527f78e5ffe28ad8e77d37b91f3cb4db79def52cd"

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
