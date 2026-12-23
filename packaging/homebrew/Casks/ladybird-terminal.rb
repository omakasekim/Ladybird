# Local cask for Ladybird.app. Not published: there is no tap. Refresh version and sha256 with
# packaging/homebrew/update.sh after building the release assets.
cask "ladybird-terminal" do
  version "0.7.1"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"

  url "https://github.com/omakasekim/Ladybird/releases/download/v#{version}/Ladybird-#{version}-macos-arm64.zip"
  name "Ladybird"
  desc "GPU terminal multiplexer for running many coding agents at once"
  homepage "https://github.com/omakasekim/Ladybird"

  conflicts_with formula: "ladybird-cli"
  depends_on arch: :arm64
  depends_on macos: :ventura

  app "Ladybird.app"
  binary "#{appdir}/Ladybird.app/Contents/MacOS/lb"
  binary "#{appdir}/Ladybird.app/Contents/MacOS/ladybirdd"
  # >>> manpages (update.sh)
  manpage "#{appdir}/Ladybird.app/Contents/Resources/man/man1/ladybird.1"
  manpage "#{appdir}/Ladybird.app/Contents/Resources/man/man1/ladybirdd.1"
  manpage "#{appdir}/Ladybird.app/Contents/Resources/man/man1/lb.1"
  # <<< manpages
  bash_completion "#{appdir}/Ladybird.app/Contents/Resources/completions/lb.bash", target: "lb"
  zsh_completion "#{appdir}/Ladybird.app/Contents/Resources/completions/_lb"
  fish_completion "#{appdir}/Ladybird.app/Contents/Resources/completions/lb.fish"

  uninstall quit: "dev.ladybird.app"

  zap trash: [
    "~/.ladybird",
    "~/Library/Saved Application State/dev.ladybird.app.savedState",
  ]

  caveats <<~EOS
    Run `lb init` once for shell completion, a starter config and a health check.
  EOS
end
