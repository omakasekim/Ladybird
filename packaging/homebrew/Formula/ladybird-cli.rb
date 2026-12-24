# Local formula for the Ladybird CLI and server (lb, ladybirdd, lb-probe), without the GUI app.
# Not published: there is no tap. Refresh version and sha256 with packaging/homebrew/update.sh.
class LadybirdCli < Formula
  desc "CLI and server of the Ladybird terminal multiplexer for coding agents"
  homepage "https://github.com/omakasekim/Ladybird"
  version "1.0.0"
  license :cannot_represent

  on_macos do
    on_arm do
      url "https://github.com/omakasekim/Ladybird/releases/download/v#{version}/Ladybird-#{version}-macos-arm64.zip"
      sha256 "3130b6751ff459d125782d1c7ca5b229e590565b3fb65c02ed0481275de83336" # macos-arm64
    end
    depends_on arch: :arm64
  end

  on_linux do
    on_arm do
      url "https://github.com/omakasekim/Ladybird/releases/download/v#{version}/ladybird-#{version}-aarch64-linux.tar.gz"
      sha256 "e47f150cee4b20125eddd26ad61e9bafad3a25adad950240b23b0fb407f72da7" # aarch64-linux
    end
    on_intel do
      url "https://github.com/omakasekim/Ladybird/releases/download/v#{version}/ladybird-#{version}-x86_64-linux.tar.gz"
      sha256 "7f7ff222dbb240734bbf2b6c3116823587bed8ff24f2099dba673fc9720e0b73" # x86_64-linux
    end
  end

  conflicts_with cask: "ladybird-terminal"

  def install
    if OS.mac?
      # The zip holds Ladybird.app; Homebrew stages into it when it is the only entry.
      root = Pathname.pwd
      root /= "Ladybird.app" unless (root/"Contents").directory?
      bin.install root/"Contents/MacOS/lb", root/"Contents/MacOS/ladybirdd", root/"Contents/MacOS/lb-probe"
      res = root/"Contents/Resources"
      man1.install Dir[res/"man/man1/*.1"]
      bash_completion.install res/"completions/lb.bash" => "lb"
      zsh_completion.install res/"completions/_lb"
      fish_completion.install res/"completions/lb.fish"
    else
      bin.install "bin/lb", "bin/ladybirdd", "bin/lb-probe"
      man1.install Dir["share/man/man1/*.1"]
      bash_completion.install "share/bash-completion/completions/lb"
      zsh_completion.install "share/zsh/site-functions/_lb"
      fish_completion.install "share/fish/vendor_completions.d/lb.fish"
    end
  end

  def caveats
    <<~EOS
      Run `lb init` once for shell completion, a starter config and a health check.
      The GUI is in the ladybird-terminal cask (macOS) or the Linux tarball.
    EOS
  end

  test do
    ENV["LADYBIRD_HOME"] = testpath/"lbhome"
    ENV["LADYBIRD_NO_AUTOSTART"] = "1"
    assert_match version.to_s, shell_output("#{bin}/lb --version")
    assert_match "compdef", shell_output("#{bin}/lb completions zsh")
    (testpath/"lbhome").mkpath
    (testpath/"lbhome/init.lua").write "ladybird.set { padding = 8 }\n"
    system bin/"lb", "config", "check"
  end
end
