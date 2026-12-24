//! A home in whose shells the names of coding agents mean stand-ins, for tests that type such a name. The
//! programs do not use it.
//!
//! A login shell puts the system's folders in front of those it was given (`path_helper` on macOS). So a
//! folder that is first in the server's PATH is not first in a pane, and the real program of whoever runs the
//! tests would start. The files written here put the stand-ins first after that has happened. Ask the shell all
//! the same before a name is typed: `command -v claude` has to print [`StandIns::path`].

use crate::testdir::TestDir;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// For the server: no folder in which somebody installs agents.
pub const PATH: &str = "/usr/bin:/bin";

/// The agents there are.
pub const AGENTS: [&str; 2] = ["claude", "codex"];

/// Says who it is, "works" on every line it gets, first on the words it was started with, and asks for leave
/// when it gets `ask`. `/exit` ends it, `/stop` puts it aside as a program does that reads ctrl+z itself. With
/// `-p` it gives one answer and ends.
const AGENT: &str = r#"
exec 2>&1
name=${0##*/}
printf '\033]0;%s stand-in\007' "$name"
case " $* " in
*" -p "*)
    echo "one answer from $name"
    sleep 6
    echo "the answer of $name"
    exit 0
    ;;
esac
works() {
    for i in 1 2 3; do
        echo "$name works $i"
        sleep 0.4
    done
    echo "$name finished $1"
}
echo "in $name"
case "$*" in
"" | -*) ;;
*) works "$*" ;;
esac
while IFS= read -r line; do
    case $line in
    /exit) exit 0 ;;
    /stop) kill -STOP 0 ;;
    ask)
        printf 'Do you want to proceed?\n\342\235\257 1. Yes\n  2. No\n'
        IFS= read -r a
        printf '\033[4A\033[Janswered %s\n' "$a"
        ;;
    *) works "$line" ;;
    esac
done
"#;

/// What runs under the name of an agent. The command line of a script is that of its interpreter, so this is a
/// program: it has `$HOME/stand-ins/NAME` run by bash as its child, with the same words, and ends as that does.
/// With STAND_IN_TITLE it writes over its words, as a program in Node does that sets its title.
const PROGRAM: &str = r#"
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

int main(int argc, char **argv) {
    const char *home = getenv("HOME");
    const char *slash = strrchr(argv[0], '/');
    const char *name = slash ? slash + 1 : argv[0];
    char script[4096];
    int status = 0;
    pid_t child;

    if (home == NULL) {
        return 126;
    }
    snprintf(script, sizeof script, "%s/stand-ins/%s", home, name);
    child = fork();
    if (child < 0) {
        return 126;
    }
    if (child == 0) {
        char **words = calloc((size_t)argc + 2, sizeof *words);
        if (words == NULL) {
            _exit(126);
        }
        words[0] = "/bin/bash";
        words[1] = script;
        memcpy(words + 2, argv + 1, (size_t)argc * sizeof *words);
        execv(words[0], words);
        _exit(127);
    }
    if (getenv("STAND_IN_TITLE") != NULL) {
        for (int i = 1; i < argc; i++) {
            memset(argv[i], 0, strlen(argv[i]));
        }
    }
    if (waitpid(child, &status, 0) != child) {
        return 126;
    }
    if (WIFSIGNALED(status)) {
        signal(WTERMSIG(status), SIG_DFL);
        kill(getpid(), WTERMSIG(status));
        return 128 + WTERMSIG(status);
    }
    return WEXITSTATUS(status);
}
"#;

pub struct StandIns {
    home: PathBuf,
}

impl StandIns {
    /// Writes the stand-ins and the files of the shells into `home`, the `$HOME` of the panes.
    pub fn new(home: &Path) -> std::io::Result<StandIns> {
        let its = StandIns {
            home: home.to_path_buf(),
        };
        let bin = its.home.join("bin");
        let fish = its.home.join(".config/fish");
        for dir in [&bin, &fish, &its.home.join("stand-ins")] {
            std::fs::create_dir_all(dir)?;
        }
        for name in AGENTS {
            its.agent(name, AGENT)?;
        }
        let first = format!("PATH='{}':{PATH}\nexport PATH\n", bin.display());
        for file in [".zshrc", ".bashrc", ".bash_profile", ".profile"] {
            std::fs::write(
                its.home.join(file),
                format!("{first}unset HISTFILE\nPS1='$ '\n"),
            )?;
        }
        let first = format!("set -gx PATH '{}' /usr/bin /bin\n", bin.display());
        std::fs::write(fish.join("config.fish"), first)?;
        Ok(its)
    }

    /// The agent `name` does what `script` says, which bash runs with the words that the agent was given.
    pub fn agent(&self, name: &str, script: &str) -> std::io::Result<()> {
        std::fs::write(self.script(name), script)?;
        match self.path(name).exists() {
            true => Ok(()),
            false => self.install(name, program()?),
        }
    }

    /// One more program that the shells find.
    pub fn add(&self, name: &str, script: &str) -> std::io::Result<()> {
        self.install(name, script.as_bytes())
    }

    fn install(&self, name: &str, program: &[u8]) -> std::io::Result<()> {
        let file = self.path(name);
        std::fs::write(&file, program)?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))
    }

    /// Where a program of this home is, as `command -v NAME` prints it there.
    pub fn path(&self, name: &str) -> PathBuf {
        self.home.join("bin").join(name)
    }

    /// The script that an agent runs.
    pub fn script(&self, name: &str) -> PathBuf {
        self.home.join("stand-ins").join(name)
    }
}

/// The shells with an integration that are on this computer.
pub fn shells() -> Vec<&'static str> {
    let all = [
        "/bin/zsh",
        "/usr/bin/zsh",
        "/bin/bash",
        "/opt/homebrew/bin/bash",
        "/opt/homebrew/bin/fish",
        "/usr/local/bin/fish",
        "/usr/bin/fish",
    ];
    let mut found: Vec<&str> = Vec::new();
    for shell in all {
        let name = |s: &str| s.rsplit('/').next().map(str::to_string);
        // A second bash is another version, a second zsh is the same one.
        let again = found.iter().any(|f| name(f) == name(shell)) && !shell.contains("homebrew");
        if !again && Path::new(shell).exists() {
            found.push(shell);
        }
    }
    found
}

/// [`PROGRAM`], made once for all tests of a process.
fn program() -> std::io::Result<&'static [u8]> {
    static MADE: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    match MADE.get_or_init(|| make().map_err(|e| format!("the stand-in for agents: {e}"))) {
        Ok(program) => Ok(program),
        Err(e) => Err(std::io::Error::other(e.clone())),
    }
}

/// With the C compiler, which Rust needs too for linking.
fn make() -> std::io::Result<Vec<u8>> {
    let dir = TestDir::new("stand-in");
    let out = dir.join("agent");
    let mut cc = Command::new("cc")
        .args(["-O1", "-x", "c", "-", "-o"])
        .arg(&out)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut to) = cc.stdin.take() {
        to.write_all(PROGRAM.as_bytes())?;
    }
    let done = cc.wait_with_output()?;
    if !done.status.success() {
        let why = String::from_utf8_lossy(&done.stderr);
        return Err(std::io::Error::other(why.into_owned()));
    }
    std::fs::read(&out)
}
