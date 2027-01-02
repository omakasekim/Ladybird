# Local formula for the Ladybird CLI and server (lb, ladybirdd, lb-probe), without the GUI app.
# Not published: there is no tap. Refresh version and sha256 with packaging/homebrew/update.sh.
class LadybirdCli < Formula
  desc "CLI and server of the Ladybird terminal multiplexer for coding agents"
  homepage "https://github.com/omakasekim/Ladybird"
  version "2.5.4"
  license :cannot_represent

  on_macos do
    on_arm do
      url "https://github.com/omakasekim/Ladybird/releases/download/v#{version}/Ladybird-#{version}-macos-arm64.zip"
      sha256 "ad57f8ee60b461423fffc63c2f2a71b0bedea8d4c6758f89ff81f1a39db4a196" # macos-arm64
    end
    depends_on arch: :arm64
  end

  on_linux do
    on_arm do
      url "https://github.com/omakasekim/Ladybird/releases/download/v#{version}/ladybird-#{version}-aarch64-linux.tar.gz"
      sha256 "9e58254683d6e1ab493d3dc9e5617cc2f0bcea31ffec816932d1a2d18415fdce" # aarch64-linux
    end
    on_intel do
      url "https://github.com/omakasekim/Ladybird/releases/download/v#{version}/ladybird-#{version}-x86_64-linux.tar.gz"
      sha256 "9a7d313a66ec2900dd80239a95f1537b930f1ae96476079904e4e15b9c027f8c" # x86_64-linux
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
