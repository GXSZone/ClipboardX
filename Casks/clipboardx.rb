cask "clipboardx" do
  arch arm: "aarch64", intel: "x86_64"

  version "0.8.22"
  sha256 arm:   "69039777c881c5e61f61c4994647e92c57bc750c49c36d71d79d818a2914c49f",
         intel: "ffc9a24e2c0f60f7b05ceb948d70d36d332eb34043498738422bb0dc1d24a1b5"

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
