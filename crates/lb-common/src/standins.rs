//! A home in whose shells the names of coding agents mean stand-ins, for tests that type such a name. The
//! programs do not use it.
//!
//! A login shell puts the system's folders in front of those it was given (`path_helper` on macOS). So a
//! folder that is first in the server's PATH is not first in a pane, and the real program of whoever runs the
//! tests would start. The files written here put the stand-ins first after that has happened. Ask the shell all
//! the same before a name is typed: `command -v claude` has to print [`StandIns::path`].

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// For the server: no folder in which somebody installs agents.
pub const PATH: &str = "/usr/bin:/bin";

/// The agents there are.
pub const AGENTS: [&str; 2] = ["claude", "codex"];

/// Says who it is, "works" on every line it gets, first on the words it was started with, and asks for leave
/// when it gets `ask`. `/exit` ends it, `/stop` puts it aside as a program does that reads ctrl+z itself. With
/// `-p` it gives one answer and ends.
const AGENT: &str = r#"
words=$STAND_IN_WORDS
unset BASH_ENV STAND_IN_WORDS
exec 2>&1
name=${0##*/}
printf '\033]0;%s stand-in\007' "$name"
case " $words " in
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
case "$words" in
"" | -*) ;;
*) works "$words" ;;
esac
while IFS= read -r line; do
    case $line in
    /exit) exit 0 ;;
    /stop) kill -STOP $$ ;;
    ask)
        printf 'Do you want to proceed?\n\342\235\257 1. Yes\n  2. No\n'
        IFS= read -r a
        printf '\033[4A\033[Janswered %s\n' "$a"
        ;;
    *) works "$line" ;;
    esac
done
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
        std::fs::create_dir_all(&bin)?;
        std::fs::create_dir_all(&fish)?;
        std::fs::write(its.home.join("agent.sh"), AGENT)?;
        for name in AGENTS {
            its.add(name, &its.script_of(name))?;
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

    /// It becomes a program whose command line is like that of a native one: its name, then only what it was
    /// given. Bash reads the file before it knows its own words.
    fn script_of(&self, name: &str) -> String {
        let agent = self.home.join("agent.sh");
        let agent = agent.display();
        format!(
            "#!/bin/bash\n\
             export BASH_ENV='{agent}' STAND_IN_WORDS=\"$*\"\n\
             exec -a {name} /bin/bash -s -- \"$@\" 2>/dev/null\n"
        )
    }

    /// One more program that the shells find.
    pub fn add(&self, name: &str, script: &str) -> std::io::Result<()> {
        let file = self.path(name);
        std::fs::write(&file, script)?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))
    }

    /// Where a program of this home is, as `command -v NAME` prints it there.
    pub fn path(&self, name: &str) -> PathBuf {
        self.home.join("bin").join(name)
    }
}
