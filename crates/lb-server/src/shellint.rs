//! Shell integration (OSC 133 + OSC 7) for zsh, bash and fish, injected without editing user files.

use std::fs;
use std::io;
use std::path::Path;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

const ZSH_ENV_SCRIPT: &str = r#"# Ladybird shell integration for zsh
if (( ${+LADYBIRD_ORIG_ZDOTDIR} )); then
    export ZDOTDIR="$LADYBIRD_ORIG_ZDOTDIR"
    unset LADYBIRD_ORIG_ZDOTDIR
else
    unset ZDOTDIR
fi

if [[ -n "${ZDOTDIR:-$HOME}" && -r "${ZDOTDIR:-$HOME}/.zshenv" && "${ZDOTDIR:-$HOME}/.zshenv" != "${(%):-%x}" ]]; then
    source "${ZDOTDIR:-$HOME}/.zshenv"
fi

if [[ -o interactive && -z "${__lb_zsh_installed:-}" ]]; then
    __lb_zsh_installed=1
    __lb_cmd_started=0
    __lb_zle_installed=0

    __lb_osc7() {
        emulate -L zsh
        local LC_ALL=C
        local __lb_pwd="$PWD"
        local __lb_len=${#__lb_pwd}
        local __lb_enc=""
        local __lb_i=1 __lb_c __lb_byte
        while (( __lb_i <= __lb_len )); do
            __lb_c="${__lb_pwd[__lb_i]}"
            case "$__lb_c" in
                [a-zA-Z0-9/._~-]) __lb_enc+="$__lb_c" ;;
                *)
                    printf -v __lb_byte '%%%02X' "'$__lb_c"
                    __lb_enc+="$__lb_byte"
                    ;;
            esac
            (( __lb_i++ ))
        done
        printf '\033]7;file://%s%s\007' "${HOST:-}" "$__lb_enc"
    }

    __lb_line_init() {
        local __lb_status=$?
        printf '\033]133;B\007'
        return "$__lb_status"
    }

    __lb_precmd() {
        local __lb_status=$?
        emulate -L zsh
        # zsh/zle is not yet loaded during .zshenv, so register the zle hook once it is.
        if (( ! ${__lb_zle_installed:-0} )) && zmodload -e zsh/zle; then
            if autoload -Uz add-zle-hook-widget 2>/dev/null; then
                add-zle-hook-widget line-init __lb_line_init 2>/dev/null && __lb_zle_installed=1
            fi
        fi
        if (( ${__lb_cmd_started:-0} )); then
            __lb_cmd_started=0
            printf '\033]133;D;%d\007' "$__lb_status"
        fi
        printf '\033]133;A\007'
        __lb_osc7
        return "$__lb_status"
    }

    __lb_preexec() {
        __lb_cmd_started=1
        printf '\033]133;C\007'
    }

    autoload -Uz add-zsh-hook
    add-zsh-hook precmd __lb_precmd
    add-zsh-hook preexec __lb_preexec

    if zmodload -e zsh/zle && autoload -Uz add-zle-hook-widget 2>/dev/null; then
        add-zle-hook-widget line-init __lb_line_init 2>/dev/null && __lb_zle_installed=1
    fi
fi
"#;

const BASH_SCRIPT: &str = r#"# Ladybird shell integration for bash
if [[ -n "${__lb_bash_installed:-}" ]]; then
    return 0
fi

if [[ -n "${LADYBIRD_BASH_LOGIN:-}" ]]; then
    unset LADYBIRD_BASH_LOGIN
    if [[ -r /etc/profile ]]; then
        source /etc/profile
    fi
    if [[ -n "${HOME:-}" && -r "$HOME/.bash_profile" ]]; then
        source "$HOME/.bash_profile"
    elif [[ -n "${HOME:-}" && -r "$HOME/.bash_login" ]]; then
        source "$HOME/.bash_login"
    elif [[ -n "${HOME:-}" && -r "$HOME/.profile" ]]; then
        source "$HOME/.profile"
    fi
else
    if [[ -n "${HOME:-}" && -r "$HOME/.bashrc" ]]; then
        source "$HOME/.bashrc"
    fi
fi

__lb_bash_installed=1
__lb_first_prompt=1
__lb_ps1_suffix='\[\e]133;B\a\]'

__lb_osc7() {
    local LC_ALL=C
    local __lb_pwd="$PWD"
    local __lb_len=${#__lb_pwd}
    local __lb_enc=""
    local __lb_i=0 __lb_c __lb_num __lb_byte
    while (( __lb_i < __lb_len )); do
        __lb_c="${__lb_pwd:__lb_i:1}"
        case "$__lb_c" in
            [a-zA-Z0-9/._~-]) __lb_enc+="$__lb_c" ;;
            *)
                # Mask to 8 bits because macOS bash 3.2 sign-extends non-ASCII char values.
                printf -v __lb_num '%d' "'$__lb_c"
                printf -v __lb_byte '%%%02X' "$(( __lb_num & 255 ))"
                __lb_enc+="$__lb_byte"
                ;;
        esac
        __lb_i=$(( __lb_i + 1 ))
    done
    printf '\033]7;file://%s%s\007' "${HOSTNAME:-}" "$__lb_enc"
}

__lb_update_ps1() {
    case "${PS1:-}" in
        *"$__lb_ps1_suffix"*) ;;
        *) PS1="${PS1:-}${__lb_ps1_suffix}" ;;
    esac
}

__lb_prompt_cmd() {
    local __lb_status=$?
    if [[ "${__lb_first_prompt:-0}" -eq 1 ]]; then
        __lb_first_prompt=0
    else
        printf '\033]133;D;%d\007' "$__lb_status"
    fi
    printf '\033]133;A\007'
    __lb_osc7
    __lb_update_ps1
    __lb_at_prompt=1
    return "$__lb_status"
}

__lb_update_ps1

if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a "* ]]; then
    PROMPT_COMMAND=("__lb_prompt_cmd" "${PROMPT_COMMAND[@]}")
elif [[ -n "${PROMPT_COMMAND:-}" ]]; then
    PROMPT_COMMAND="__lb_prompt_cmd; ${PROMPT_COMMAND}"
else
    PROMPT_COMMAND="__lb_prompt_cmd"
fi

if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
    __lb_ps0='\e]133;C\a'
    case "${PS0:-}" in
        *"$__lb_ps0"*) ;;
        *) PS0="${PS0:-}${__lb_ps0}" ;;
    esac
elif [[ -z "$(trap -p DEBUG)" ]]; then
    # bash < 4.4 has no PS0: mark command start from the first DEBUG trap after a prompt.
    __lb_dbg() {
        [[ "${__lb_at_prompt:-0}" == 1 && -z "${COMP_LINE:-}" ]] || return 0
        case "$BASH_COMMAND" in __lb_prompt_cmd*) return 0 ;; esac
        __lb_at_prompt=0
        printf '\033]133;C\007'
    }
    trap '__lb_dbg' DEBUG
fi
"#;

const FISH_SCRIPT: &str = r#"# Ladybird shell integration for fish
if set -q LADYBIRD_XDG_DIR
    set -l __lb_new_xdg
    for __lb_dir in (string split ':' -- "$XDG_DATA_DIRS")
        if test "$__lb_dir" != "$LADYBIRD_XDG_DIR"
            set __lb_new_xdg $__lb_new_xdg "$__lb_dir"
        end
    end
    if test (count $__lb_new_xdg) -gt 0
        set -gx XDG_DATA_DIRS (string join ':' -- $__lb_new_xdg)
    else
        set -e XDG_DATA_DIRS
    end
    set -e LADYBIRD_XDG_DIR
end

if status is-interactive
    function __lb_osc7
        set -l __lb_host
        if set -q hostname
            set __lb_host "$hostname"
        end
        set -l __lb_enc (string escape --style=url -- "$PWD" | string replace -a '%2F' '/')
        printf '\033]7;file://%s%s\007' "$__lb_host" "$__lb_enc"
    end

    function __lb_prompt --on-event fish_prompt
        set -l __lb_status $status
        printf '\033]133;A\007'
        __lb_osc7
        printf '\033]133;B\007'
        return $__lb_status
    end

    function __lb_preexec --on-event fish_preexec
        printf '\033]133;C\007'
    end

    function __lb_postexec --on-event fish_postexec
        set -l __lb_status $status
        printf '\033]133;D;%d\007' $__lb_status
        return $__lb_status
    end
end
"#;

const DEFAULT_XDG_DATA_DIRS: &str = "/usr/local/share:/usr/share";

fn ensure_dir_private(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Atomic (temp + rename), so a shell starting during a server restart never sources a
/// half-written script, and a symlink at `path` is replaced rather than followed.
fn write_file_private(path: &Path, content: &str) -> io::Result<()> {
    crate::server::write_atomic(path, content.as_bytes(), 0o600)
}

/// Write the integration scripts under `home/shell/` (zsh/.zshenv, bash/ladybird.bash, fish/fish/vendor_conf.d/ladybird.fish). Overwrites every start; dirs 0700, files 0600.
pub fn install(home: &Path) -> io::Result<()> {
    let shell_dir = home.join("shell");
    let zsh_dir = shell_dir.join("zsh");
    let bash_dir = shell_dir.join("bash");
    let fish_root = shell_dir.join("fish");
    let fish_inner = fish_root.join("fish");
    let fish_vendor = fish_inner.join("vendor_conf.d");

    for dir in [
        &shell_dir,
        &zsh_dir,
        &bash_dir,
        &fish_root,
        &fish_inner,
        &fish_vendor,
    ] {
        ensure_dir_private(dir)?;
    }

    write_file_private(&zsh_dir.join(".zshenv"), ZSH_ENV_SCRIPT)?;
    write_file_private(&bash_dir.join("ladybird.bash"), BASH_SCRIPT)?;
    write_file_private(&fish_vendor.join("ladybird.fish"), FISH_SCRIPT)?;
    Ok(())
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum Shell {
    Zsh,
    Bash,
    Fish,
}

fn detect_shell(argv0: &str) -> Option<Shell> {
    let base = Path::new(argv0).file_name()?.to_str()?;
    let name = base.strip_prefix('-').unwrap_or(base);
    match name {
        "zsh" => Some(Shell::Zsh),
        "bash" => Some(Shell::Bash),
        "fish" => Some(Shell::Fish),
        _ => None,
    }
}

/// Whether bash started with these arguments (after argv[0]) is an interactive shell, following
/// bash's own rule: interactive with `-i`, or with neither `-c` nor a script operand (`-s` reads
/// commands from stdin, which is the pane's tty). Options that take a value (`-o`, `-O`,
/// `--rcfile`, `--init-file`) skip it; `--` ends the options.
fn bash_is_interactive(args: &[String]) -> bool {
    let mut it = args.iter();
    let (mut command, mut stdin, mut forced) = (false, false, false);
    while let Some(arg) = it.next() {
        let a = arg.as_str();
        if a == "--" || a == "-" {
            // The next word, if any, is the script.
            return forced || stdin || (it.next().is_none() && !command);
        }
        if a == "--rcfile" || a == "--init-file" {
            it.next();
            continue;
        }
        if a.starts_with("--") {
            continue;
        }
        if let Some(flags) = a.strip_prefix('-').or_else(|| a.strip_prefix('+')) {
            for (i, f) in flags.chars().enumerate() {
                match f {
                    'c' => command = true,
                    's' => stdin = true,
                    'i' => forced = true,
                    'o' | 'O' => {
                        // The value is the rest of this word, or the next word.
                        if i + 1 == flags.len() {
                            it.next();
                        }
                        break;
                    }
                    _ => {}
                }
            }
            continue;
        }
        // First operand: the script (or, with -c, the command string; with -s, a parameter).
        return forced || stdin;
    }
    forced || stdin || !command
}

/// Given the argv the server is about to spawn, return (new argv, extra env vars) that inject the integration.
/// `getenv` reads the server's environment (pass |k| std::env::var(k).ok()). Unknown programs: argv unchanged, no env.
pub fn inject(
    home: &Path,
    argv: &[String],
    getenv: &dyn Fn(&str) -> Option<String>,
) -> (Vec<String>, Vec<(String, String)>) {
    let Some(argv0) = argv.first() else {
        return (Vec::new(), Vec::new());
    };
    let Some(shell) = detect_shell(argv0) else {
        return (argv.to_vec(), Vec::new());
    };

    let shell_dir = home.join("shell");
    match shell {
        Shell::Zsh => {
            let zdotdir = shell_dir.join("zsh").to_string_lossy().into_owned();
            let mut env = vec![("ZDOTDIR".to_string(), zdotdir)];
            if let Some(orig) = getenv("ZDOTDIR") {
                env.push(("LADYBIRD_ORIG_ZDOTDIR".to_string(), orig));
            }
            (argv.to_vec(), env)
        }
        Shell::Bash => {
            // `bash script.sh`, `bash -c cmd`: not interactive, so no rcfile and no `-i` (forcing
            // `-i` would make a script run with job control, aliases and the user's bashrc).
            if !bash_is_interactive(&argv[1..]) {
                return (argv.to_vec(), Vec::new());
            }
            let rcfile = shell_dir
                .join("bash")
                .join("ladybird.bash")
                .to_string_lossy()
                .into_owned();
            let mut is_login = argv0.starts_with('-');
            let bin = argv0.strip_prefix('-').unwrap_or(argv0).to_string();

            let mut new_argv = vec![bin, "--rcfile".to_string(), rcfile, "-i".to_string()];
            let mut end_of_flags = false;
            for arg in &argv[1..] {
                if !end_of_flags {
                    if arg == "--" {
                        end_of_flags = true;
                        new_argv.push(arg.clone());
                        continue;
                    }
                    if arg == "-l" || arg == "--login" {
                        is_login = true;
                        continue;
                    }
                    if arg == "-i" {
                        continue;
                    }
                }
                new_argv.push(arg.clone());
            }

            let mut env = Vec::new();
            if is_login {
                env.push(("LADYBIRD_BASH_LOGIN".to_string(), "1".to_string()));
            }
            (new_argv, env)
        }
        Shell::Fish => {
            let fish_dir = shell_dir.join("fish").to_string_lossy().into_owned();
            let orig = getenv("XDG_DATA_DIRS")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| DEFAULT_XDG_DATA_DIRS.to_string());
            let env = vec![
                ("XDG_DATA_DIRS".to_string(), format!("{fish_dir}:{orig}")),
                ("LADYBIRD_XDG_DIR".to_string(), fish_dir),
            ];
            (argv.to_vec(), env)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let pid = std::process::id();
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!("ladybird-shellint-{tag}-{pid}-{ts}-{n}"));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn on_path(bin: &str) -> bool {
        let Some(paths) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&paths).any(|dir| {
            let candidate = dir.join(bin);
            candidate.is_file()
        })
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn install_creates_files_with_0600_and_dirs_0700() {
        let tmp = TempDir::new("install");
        install(&tmp.path).unwrap();

        let files = [
            tmp.path.join("shell/zsh/.zshenv"),
            tmp.path.join("shell/bash/ladybird.bash"),
            tmp.path.join("shell/fish/fish/vendor_conf.d/ladybird.fish"),
        ];
        for f in &files {
            assert!(f.is_file(), "missing {}", f.display());
            #[cfg(unix)]
            {
                let mode = fs::metadata(f).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "file {} mode {:o}", f.display(), mode);
            }
        }

        let dirs = [
            tmp.path.join("shell"),
            tmp.path.join("shell/zsh"),
            tmp.path.join("shell/bash"),
            tmp.path.join("shell/fish"),
            tmp.path.join("shell/fish/fish"),
            tmp.path.join("shell/fish/fish/vendor_conf.d"),
        ];
        for d in &dirs {
            assert!(d.is_dir(), "missing {}", d.display());
            #[cfg(unix)]
            {
                let mode = fs::metadata(d).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o700, "dir {} mode {:o}", d.display(), mode);
            }
        }

        // Overwrite test: make a file readable/writable by all and mutate it, then reinstall.
        fs::write(&files[0], "stale").unwrap();
        #[cfg(unix)]
        fs::set_permissions(&files[0], fs::Permissions::from_mode(0o644)).unwrap();
        install(&tmp.path).unwrap();
        assert!(
            fs::read_to_string(&files[0])
                .unwrap()
                .contains("__lb_precmd")
        );
        #[cfg(unix)]
        {
            let mode = fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn inject_cases() {
        let tmp = TempDir::new("inject");
        let home = &tmp.path;
        let zsh_dir = home.join("shell/zsh").to_string_lossy().into_owned();
        let bash_rc = home
            .join("shell/bash/ladybird.bash")
            .to_string_lossy()
            .into_owned();
        let fish_dir = home.join("shell/fish").to_string_lossy().into_owned();

        let no_env = |_: &str| None;
        let with_env = |k: &str| match k {
            "ZDOTDIR" => Some("/orig/zdot".to_string()),
            "XDG_DATA_DIRS" => Some("/orig/xdg".to_string()),
            _ => None,
        };

        // ["/bin/zsh", "-l"] without ZDOTDIR
        let (argv, env) = inject(home, &s(&["/bin/zsh", "-l"]), &no_env);
        assert_eq!(argv, s(&["/bin/zsh", "-l"]));
        assert_eq!(env, vec![("ZDOTDIR".to_string(), zsh_dir.clone())]);

        // ["-zsh"] with ZDOTDIR
        let (argv, env) = inject(home, &s(&["-zsh"]), &with_env);
        assert_eq!(argv, s(&["-zsh"]));
        assert_eq!(
            env,
            vec![
                ("ZDOTDIR".to_string(), zsh_dir.clone()),
                (
                    "LADYBIRD_ORIG_ZDOTDIR".to_string(),
                    "/orig/zdot".to_string()
                ),
            ]
        );

        // ["bash"]
        let (argv, env) = inject(home, &s(&["bash"]), &no_env);
        assert_eq!(
            argv,
            vec![
                "bash".to_string(),
                "--rcfile".to_string(),
                bash_rc.clone(),
                "-i".to_string(),
            ]
        );
        assert!(env.is_empty());

        // ["bash", "-l"]
        let (argv, env) = inject(home, &s(&["bash", "-l"]), &no_env);
        assert_eq!(
            argv,
            vec![
                "bash".to_string(),
                "--rcfile".to_string(),
                bash_rc.clone(),
                "-i".to_string(),
            ]
        );
        assert_eq!(
            env,
            vec![("LADYBIRD_BASH_LOGIN".to_string(), "1".to_string())]
        );

        // ["-bash"]
        let (argv, env) = inject(home, &s(&["-bash"]), &no_env);
        assert_eq!(
            argv,
            vec![
                "bash".to_string(),
                "--rcfile".to_string(),
                bash_rc,
                "-i".to_string(),
            ]
        );
        assert_eq!(
            env,
            vec![("LADYBIRD_BASH_LOGIN".to_string(), "1".to_string())]
        );

        // ["fish"] without XDG_DATA_DIRS
        let (argv, env) = inject(home, &s(&["fish"]), &no_env);
        assert_eq!(argv, s(&["fish"]));
        assert_eq!(
            env,
            vec![
                (
                    "XDG_DATA_DIRS".to_string(),
                    format!("{fish_dir}:{DEFAULT_XDG_DATA_DIRS}"),
                ),
                ("LADYBIRD_XDG_DIR".to_string(), fish_dir.clone()),
            ]
        );

        // ["fish"] with XDG_DATA_DIRS
        let (argv, env) = inject(home, &s(&["fish"]), &with_env);
        assert_eq!(argv, s(&["fish"]));
        assert_eq!(
            env,
            vec![
                ("XDG_DATA_DIRS".to_string(), format!("{fish_dir}:/orig/xdg")),
                ("LADYBIRD_XDG_DIR".to_string(), fish_dir),
            ]
        );

        // ["vim"]
        let (argv, env) = inject(home, &s(&["vim"]), &with_env);
        assert_eq!(argv, s(&["vim"]));
        assert!(env.is_empty());
    }

    #[test]
    fn zsh_integration_sources_user_files_restores_zdotdir_and_installs_hook() {
        if !on_path("zsh") {
            eprintln!("skipping zsh test: zsh not on PATH");
            return;
        }
        let lb_home = TempDir::new("zsh-lb");
        let user_home = TempDir::new("zsh-user");
        install(&lb_home.path).unwrap();

        fs::write(user_home.path.join(".zshenv"), "export USERENV=1\n").unwrap();
        fs::write(user_home.path.join(".zshrc"), "export USERRC=1\n").unwrap();

        let (argv, env) = inject(
            &lb_home.path,
            &s(&[
                "zsh",
                "-i",
                "-c",
                "printf '%s|%s|%s|%s\\n' \"$USERENV\" \"$USERRC\" \"$ZDOTDIR\" \"$(whence -w __lb_precmd)\"",
            ]),
            &|_| None,
        );

        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .env_remove("ZDOTDIR")
            .env_remove("LADYBIRD_ORIG_ZDOTDIR")
            .env("HOME", &user_home.path)
            .stdin(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "zsh failed: stdout={stdout} stderr={stderr}"
        );
        assert!(
            stdout.contains("1|1||__lb_precmd: function"),
            "unexpected zsh stdout: {stdout:?} stderr: {stderr:?}"
        );
    }

    #[test]
    fn zsh_osc7_encodes_space_percent_and_utf8() {
        if !on_path("zsh") {
            eprintln!("skipping zsh osc7 test: zsh not on PATH");
            return;
        }
        let lb_home = TempDir::new("zsh-osc7-lb");
        let user_home = TempDir::new("zsh-osc7-user");
        let weird_dir = user_home.path.join("a b%c é");
        fs::create_dir_all(&weird_dir).unwrap();
        install(&lb_home.path).unwrap();

        let (argv, env) = inject(
            &lb_home.path,
            &s(&["zsh", "-i", "-c", "__lb_osc7"]),
            &|_| None,
        );
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .current_dir(&weird_dir)
            .env_remove("ZDOTDIR")
            .env_remove("LADYBIRD_ORIG_ZDOTDIR")
            .env("HOME", &user_home.path)
            .stdin(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("\x1b]7;file://") && stdout.contains("a%20b%25c%20%C3%A9\x07"),
            "unexpected zsh osc7 stdout: {stdout:?}"
        );
    }

    #[test]
    fn bash_integration_sources_bashrc_keeps_prompt_command_and_guards_ps1() {
        if !on_path("bash") {
            eprintln!("skipping bash test: bash not on PATH");
            return;
        }
        let lb_home = TempDir::new("bash-lb");
        let user_home = TempDir::new("bash-user");
        install(&lb_home.path).unwrap();

        fs::write(
            user_home.path.join(".bashrc"),
            "export USERRC=42\nPROMPT_COMMAND='__user_pc'\n",
        )
        .unwrap();

        let script = r#"__lb_update_ps1; printf 'VAR=%s\nPC=%s\nPS1_COUNT=%s\n' "$USERRC" "$PROMPT_COMMAND" "$(printf '%s' "$PS1" | awk '{print gsub(/133;B/, "")}')""#;
        let (argv, env) = inject(&lb_home.path, &s(&["bash", "-i", "-c", script]), &|_| None);

        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .env_remove("LADYBIRD_BASH_LOGIN")
            .env_remove("PROMPT_COMMAND")
            .env("HOME", &user_home.path)
            .stdin(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "bash failed: stdout={stdout} stderr={stderr}"
        );
        assert!(stdout.contains("VAR=42"), "stdout={stdout:?}");
        assert!(
            stdout.contains("PC=__lb_prompt_cmd; __user_pc"),
            "stdout={stdout:?}"
        );
        assert!(stdout.contains("PS1_COUNT=1"), "stdout={stdout:?}");
    }

    #[test]
    fn bash_osc7_encodes_space_percent_and_utf8() {
        if !on_path("bash") {
            eprintln!("skipping bash osc7 test: bash not on PATH");
            return;
        }
        let lb_home = TempDir::new("bash-osc7-lb");
        let user_home = TempDir::new("bash-osc7-user");
        let weird_dir = user_home.path.join("a b%c é");
        fs::create_dir_all(&weird_dir).unwrap();
        install(&lb_home.path).unwrap();

        let (argv, env) = inject(
            &lb_home.path,
            &s(&["bash", "-i", "-c", "__lb_osc7"]),
            &|_| None,
        );
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .current_dir(&weird_dir)
            .env_remove("LADYBIRD_BASH_LOGIN")
            .env("HOME", &user_home.path)
            .stdin(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("\x1b]7;file://") && stdout.contains("a%20b%25c%20%C3%A9\x07"),
            "unexpected bash osc7 stdout: {stdout:?}"
        );
    }

    #[test]
    fn bash_preserves_exit_status_and_skips_first_d_marker() {
        if !on_path("bash") {
            eprintln!("skipping bash status test: bash not on PATH");
            return;
        }
        let lb_home = TempDir::new("bash-stat-lb");
        let user_home = TempDir::new("bash-stat-user");
        install(&lb_home.path).unwrap();

        fs::write(
            user_home.path.join(".bashrc"),
            "__user_pc() { printf 'USER_GOT=%d\\n' $?; }\nPROMPT_COMMAND='__user_pc'\n",
        )
        .unwrap();

        let script = r#"
(exit 7)
eval "$PROMPT_COMMAND"
(exit 3)
eval "$PROMPT_COMMAND"
"#;
        let (argv, env) = inject(&lb_home.path, &s(&["bash", "-i", "-c", script]), &|_| None);
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .env_remove("LADYBIRD_BASH_LOGIN")
            .env_remove("PROMPT_COMMAND")
            .env("HOME", &user_home.path)
            .stdin(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stdout.contains("\x1b]133;D;7\x07"),
            "first prompt should not emit D: {stdout:?}"
        );
        assert!(
            stdout.contains("\x1b]133;D;3\x07"),
            "second prompt should emit D;3: {stdout:?}"
        );
        assert!(stdout.contains("USER_GOT=7"), "stdout={stdout:?}");
        assert!(stdout.contains("USER_GOT=3"), "stdout={stdout:?}");
        assert!(stdout.contains("\x1b]133;A\x07"), "missing A: {stdout:?}");
    }

    #[test]
    fn bash_login_sources_bash_profile() {
        if !on_path("bash") {
            eprintln!("skipping bash login test: bash not on PATH");
            return;
        }
        let lb_home = TempDir::new("bash-login-lb");
        let user_home = TempDir::new("bash-login-user");
        install(&lb_home.path).unwrap();

        fs::write(
            user_home.path.join(".bash_profile"),
            "export FROM_PROFILE=yes\n",
        )
        .unwrap();

        let (argv, env) = inject(
            &lb_home.path,
            &s(&[
                "bash",
                "-l",
                "-c",
                "printf '%s|%s\\n' \"$FROM_PROFILE\" \"${LADYBIRD_BASH_LOGIN:-unset}\"",
            ]),
            &|_| None,
        );
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .env_remove("LADYBIRD_BASH_LOGIN")
            .env("HOME", &user_home.path)
            .stdin(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success());
        assert!(stdout.contains("yes|unset"), "stdout={stdout:?}");
    }

    #[test]
    fn fish_integration_restores_xdg_and_defines_prompt_hook() {
        if !on_path("fish") {
            eprintln!("skipping fish test: fish not on PATH");
            return;
        }
        let lb_home = TempDir::new("fish-lb");
        let user_home = TempDir::new("fish-user");
        install(&lb_home.path).unwrap();

        let orig_xdg = "/usr/local/share:/usr/share";
        let (argv, env) = inject(
            &lb_home.path,
            &s(&[
                "fish",
                "-i",
                "-c",
                "echo XDG=$XDG_DATA_DIRS; functions -q __lb_prompt; and echo HAS_HOOK=1",
            ]),
            &|k| (k == "XDG_DATA_DIRS").then(|| orig_xdg.to_string()),
        );

        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .env("HOME", &user_home.path)
            .stdin(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "fish failed: stdout={stdout} stderr={stderr}"
        );
        assert!(
            stdout.contains(&format!("XDG={orig_xdg}")),
            "stdout={stdout:?}"
        );
        assert!(stdout.contains("HAS_HOOK=1"), "stdout={stdout:?}");
    }

    #[test]
    fn zsh_pty_emits_osc_markers() {
        if !on_path("zsh") || !on_path("script") {
            eprintln!("skipping zsh pty test: zsh or script not on PATH");
            return;
        }
        let lb_home = TempDir::new("zsh-pty-lb");
        let user_home = TempDir::new("zsh-pty-user");
        install(&lb_home.path).unwrap();
        fs::write(user_home.path.join(".zshrc"), "PS1='%# '\n").unwrap();

        let (_argv, env) = inject(&lb_home.path, &s(&["zsh", "-i"]), &|_| None);
        let mut cmd = Command::new("script");
        #[cfg(target_os = "macos")]
        cmd.args(["-q", "/dev/null", "zsh", "-i"]);
        #[cfg(not(target_os = "macos"))]
        cmd.args(["-q", "-c", "zsh -i", "/dev/null"]);

        cmd.env_remove("ZDOTDIR")
            .env_remove("LADYBIRD_ORIG_ZDOTDIR")
            .env("HOME", &user_home.path)
            .env("TERM", "xterm-256color")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().unwrap();
        let mut stdout_pipe = child.stdout.take().unwrap();
        let mut stdin = child.stdin.take().unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            use std::io::Read;
            let mut all = Vec::new();
            let mut buf = [0u8; 4096];
            let mut signaled = false;
            loop {
                match stdout_pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        all.extend_from_slice(&buf[..n]);
                        if !signaled && all.windows(7).any(|w| w == b"\x1b]133;A") {
                            signaled = true;
                            let _ = tx.send(());
                        }
                    }
                }
            }
            all
        });

        let saw_prompt = rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
        if saw_prompt {
            let _ = stdin.write_all(b"echo hi\nexit\n");
            let _ = stdin.flush();
        }
        // Keep stdin open until the shell exits so `script` does not inject ^D prematurely.
        let status = (|| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(s) = child.try_wait().unwrap() {
                    return s;
                }
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    return child.wait().unwrap();
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        })();
        drop(stdin);
        let raw = reader.join().unwrap();
        let stdout = String::from_utf8_lossy(&raw);
        assert!(saw_prompt, "timed out waiting for first prompt: {stdout:?}");
        assert!(status.success(), "script exited {status}: {stdout:?}");
        for marker in [
            "\x1b]133;A",
            "\x1b]133;B",
            "\x1b]133;C",
            "\x1b]133;D;0",
            "\x1b]7;file://",
        ] {
            assert!(
                stdout.contains(marker),
                "missing marker {marker:?} in pty output: {stdout:?}"
            );
        }
    }

    /// Security regression (SECURITY.md, bash -i): a non-interactive `bash script.sh` or
    /// `bash -c cmd` must run exactly as given, without `--rcfile … -i`.
    #[test]
    fn bash_scripts_are_not_made_interactive() {
        let home = Path::new("/h");
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let no_env = |_: &str| None;
        for argv in [
            &["bash", "script.sh"][..],
            &["bash", "script.sh", "-i"],
            &["bash", "-c", "echo hi"],
            &["bash", "-lc", "echo hi"],
            &["/bin/bash", "-e", "-o", "pipefail", "run.sh", "arg"],
            &["bash", "--norc", "--", "run.sh"],
            &["-bash", "-c", "true"],
            &["bash", "--rcfile", "x", "script.sh"],
        ] {
            let (out, env) = inject(home, &s(argv), &no_env);
            assert_eq!(out, s(argv), "{argv:?} was rewritten");
            assert!(env.is_empty(), "{argv:?}");
        }
        for argv in [
            &["bash"][..],
            &["bash", "-l"],
            &["bash", "-i", "script.sh"],
            &["bash", "-s", "arg"],
            &["bash", "-o", "vi"],
            &["bash", "--norc"],
            &["bash", "-ic", "echo"],
            &["bash", "--"],
        ] {
            let (out, _) = inject(home, &s(argv), &no_env);
            assert!(out.iter().any(|a| a == "--rcfile"), "{argv:?} not injected");
            assert!(out.iter().any(|a| a == "-i"), "{argv:?}");
        }
    }
}
