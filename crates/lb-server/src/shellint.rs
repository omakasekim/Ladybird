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
        # zsh/zle is not yet loaded during .zshenv, and zsh itself loads it only after this hook when nothing in
        # .zshrc did (bindkey, compinit): the first line would have no mark, and its command no text.
        if (( ! ${__lb_zle_installed:-0} )) && [[ -o zle ]] && zmodload zsh/zle 2>/dev/null; then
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

    # The jobs that are stopped, by process group. `jobs` says so in the user's language.
    function __lb_stopped
        for __lb_job in (jobs)
            set -l __lb_part (string split \t -- "$__lb_job")
            test "$__lb_part[-2]" = (_ stopped); and echo $__lb_part[2]
        end
    end

    function __lb_preexec --on-event fish_preexec
        set -g __lb_jobs (jobs -g)
        printf '\033]133;C;aid=ladybird\007'
    end

    function __lb_postexec --on-event fish_postexec
        set -l __lb_status $status
        # Other shells give a command that was stopped (ctrl+z) 128 + the signal; fish keeps the status of the
        # one before. What was stopped is a new job, or after `fg` there are as many jobs as before.
        set -l __lb_code $__lb_status
        set -l __lb_now (jobs -g)
        for __lb_job in (__lb_stopped)
            if not contains -- $__lb_job $__lb_jobs
                set __lb_code 148
            else if string match -qr '^\s*fg\b' -- "$argv[1]"; and test (count $__lb_now) -ge (count $__lb_jobs)
                set __lb_code 148
            end
        end
        printf '\033]133;D;%d;aid=ladybird\007' $__lb_code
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

/// Whether there is an integration for the shell of `argv`.
pub fn knows(argv: &[String]) -> bool {
    argv.first().is_some_and(|a| detect_shell(a).is_some())
}

/// Is the script that [`inject`] would point `argv`'s shell at really there? Without it zsh would
/// start with an empty `ZDOTDIR` and skip the user's own startup files, and bash would refuse
/// its `--rcfile`. It goes missing on a full disk or when someone empties `shell/`.
pub fn installed(home: &Path, argv: &[String]) -> bool {
    let file = match argv.first().and_then(|a| detect_shell(a)) {
        Some(Shell::Zsh) => "zsh/.zshenv",
        Some(Shell::Bash) => "bash/ladybird.bash",
        Some(Shell::Fish) => "fish/fish/vendor_conf.d/ladybird.fish",
        None => return true,
    };
    std::fs::metadata(home.join("shell").join(file)).is_ok_and(|m| m.is_file() && m.len() > 0)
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

            let mut new_argv = vec![bin, "--rcfile".to_string(), rcfile];
            // bash takes long options only before the short ones, so `-i` comes after those that were given.
            let mut rest = argv[1..].iter().peekable();
            while let Some(arg) = rest.next_if(|a| a.starts_with("--") && a.as_str() != "--") {
                if arg == "--login" {
                    is_login = true;
                    continue;
                }
                new_argv.push(arg.clone());
                if arg == "--rcfile" || arg == "--init-file" {
                    new_argv.extend(rest.next().cloned());
                }
            }
            new_argv.push("-i".to_string());
            let mut end_of_flags = false;
            for arg in rest {
                if !end_of_flags {
                    if arg == "--" {
                        end_of_flags = true;
                        new_argv.push(arg.clone());
                        continue;
                    }
                    if arg == "-l" {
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
#[path = "shellint_tests.rs"]
mod tests;
