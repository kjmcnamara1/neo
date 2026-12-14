use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct ShellLaunch {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub integration: bool,
    pub has_cmd_query: bool,
    pub cleanup_dir: Option<PathBuf>,
}

const FISH_INIT: &str = r#"
function __neo_setup --on-event fish_prompt
    functions -e __neo_setup
    function __neo_report_cmd
        printf "\e]1337;neo_cmd=%s;%s\e\\" (commandline -C) (string escape --style=url -- (commandline))
    end
    for m in default insert visual
        bind -M $m ctrl-alt-shift-f12 'commandline -r ""' 2>/dev/null
        bind -M $m ctrl-alt-shift-f11 __neo_report_cmd 2>/dev/null
    end
end
"#;

const BASH_RC: &str = r#"
[ -f /etc/bash.bashrc ] && source /etc/bash.bashrc
[ -f ~/.bashrc ] && source ~/.bashrc
__neo_ps1_wrapped=""
__neo_preexec_armed=0
__neo_preexec() {
    if [ "$__neo_preexec_armed" = 1 ]; then
        __neo_preexec_armed=0
        printf "\033]133;C\a"
    fi
}
__neo_precmd() {
    local ec=$?
    if [ -n "$__neo_ran" ]; then
        printf "\033]133;D;%d\a" "$ec"
    fi
    __neo_ran=1
    printf "\033]133;A\a"
    if [ "$PS1" != "$__neo_ps1_wrapped" ]; then
        PS1="${PS1}\[\033]133;B\a\]"
        __neo_ps1_wrapped="$PS1"
    fi
    __neo_preexec_armed=1
}
if declare -p PROMPT_COMMAND 2>/dev/null | grep -q 'declare -a'; then
    PROMPT_COMMAND+=(__neo_precmd)
elif [ -n "$PROMPT_COMMAND" ]; then
    PROMPT_COMMAND="${PROMPT_COMMAND}; __neo_precmd"
else
    PROMPT_COMMAND="__neo_precmd"
fi
PS0="${PS0}\$(__neo_preexec)"
bind -m emacs -x '"\e[24;8~":"READLINE_LINE=; READLINE_POINT=0"' 2>/dev/null
bind -m vi-insert -x '"\e[24;8~":"READLINE_LINE=; READLINE_POINT=0"' 2>/dev/null
bind -m vi-command -x '"\e[24;8~":"READLINE_LINE=; READLINE_POINT=0"' 2>/dev/null
"#;

const ZSH_ENV: &str = r#"
if [ -n "$NEO_ORIG_ZDOTDIR" ]; then
    ZDOTDIR="$NEO_ORIG_ZDOTDIR"
else
    unset ZDOTDIR
fi
[ -f "${ZDOTDIR:-$HOME}/.zshenv" ] && source "${ZDOTDIR:-$HOME}/.zshenv"
"#;

const ZSH_RC: &str = r#"
[ -f "${ZDOTDIR:-$HOME}/.zshrc" ] && source "${ZDOTDIR:-$HOME}/.zshrc"
autoload -Uz add-zsh-hook
__neo_ran=
__neo_precmd() {
    local ec=$?
    if [ -n "$__neo_ran" ]; then
        printf "\e]133;D;%d\a" "$ec"
    fi
    __neo_ran=1
    printf "\e]133;A\a"
}
__neo_preexec() {
    printf "\e]133;C\a"
}
add-zsh-hook precmd __neo_precmd
add-zsh-hook preexec __neo_preexec
PS1="${PS1}%{$(printf '\e]133;B\a')%}"
__neo_clear() {
    BUFFER=""
    CURSOR=0
}
__neo_report_cmd() {
    local LC_ALL=C i ch hex enc=""
    for (( i = 1; i <= ${#BUFFER}; i++ )); do
        ch="${BUFFER[i]}"
        case "$ch" in
            [A-Za-z0-9._~-]) enc+="$ch" ;;
            *) printf -v hex "%%%02X" "'$ch"; enc+="$hex" ;;
        esac
    done
    printf "\e]1337;neo_cmd=%s;%s\e\\" "$CURSOR" "$enc" > /dev/tty
}
zle -N __neo_clear
zle -N __neo_report_cmd
for m in emacs viins vicmd; do
    bindkey -M "$m" '\e[24;8~' __neo_clear 2>/dev/null
    bindkey -M "$m" '\e[23;8~' __neo_report_cmd 2>/dev/null
done
"#;

pub fn shell_program() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_string())
}

pub fn shell_basename(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program)
}

/// Pure shell-integration detection before spawning.
pub fn detect_shell(cmd: Option<&str>) -> (bool, bool) {
    if cmd.is_some() {
        return (false, false);
    }
    let prog = shell_program();
    match shell_basename(&prog) {
        "fish" | "zsh" => (true, true),
        "bash" => (true, false),
        _ => (false, false),
    }
}

pub fn prepare_shell(cmd: Option<&str>) -> ShellLaunch {
    let program = shell_program();
    if let Some(c) = cmd {
        return ShellLaunch {
            program,
            args: vec!["-c".to_string(), c.to_string()],
            env: Vec::new(),
            integration: false,
            has_cmd_query: false,
            cleanup_dir: None,
        };
    }
    match shell_basename(&program) {
        "fish" => ShellLaunch {
            program,
            args: vec!["-i".to_string(), "-C".to_string(), FISH_INIT.to_string()],
            env: Vec::new(),
            integration: true,
            has_cmd_query: true,
            cleanup_dir: None,
        },
        "bash" => match make_private_dir("bash").and_then(|dir| {
            let rc = dir.join("rc.sh");
            fs::write(&rc, BASH_RC)?;
            Ok((dir, rc))
        }) {
            Ok((dir, rc)) => ShellLaunch {
                program,
                args: vec![
                    "--rcfile".to_string(),
                    rc.to_string_lossy().into_owned(),
                    "-i".to_string(),
                ],
                env: Vec::new(),
                integration: true,
                has_cmd_query: false,
                cleanup_dir: Some(dir),
            },
            Err(_) => ShellLaunch {
                program,
                args: vec!["-i".to_string()],
                env: Vec::new(),
                integration: false,
                has_cmd_query: false,
                cleanup_dir: None,
            },
        },
        "zsh" => match make_private_dir("zsh").and_then(|dir| {
            fs::write(dir.join(".zshenv"), ZSH_ENV)?;
            fs::write(dir.join(".zshrc"), ZSH_RC)?;
            Ok(dir)
        }) {
            Ok(dir) => {
                let mut env = vec![("ZDOTDIR".to_string(), dir.to_string_lossy().into_owned())];
                if let Ok(orig) = std::env::var("ZDOTDIR") {
                    env.push(("NEO_ORIG_ZDOTDIR".to_string(), orig));
                }
                ShellLaunch {
                    program,
                    args: vec!["-i".to_string()],
                    env,
                    integration: true,
                    has_cmd_query: true,
                    cleanup_dir: Some(dir),
                }
            }
            Err(_) => ShellLaunch {
                program,
                args: vec!["-i".to_string()],
                env: Vec::new(),
                integration: false,
                has_cmd_query: false,
                cleanup_dir: None,
            },
        },
        _ => ShellLaunch {
            program,
            args: vec!["-i".to_string()],
            env: Vec::new(),
            integration: false,
            has_cmd_query: false,
            cleanup_dir: None,
        },
    }
}

fn make_private_dir(tag: &str) -> std::io::Result<PathBuf> {
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("neo-{tag}-{}-{seq}", std::process::id()));
    fs::create_dir(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_command_disables_shell_integration() {
        assert_eq!(detect_shell(Some("ls")), (false, false));
        let launch = prepare_shell(Some("echo hi"));
        assert!(!launch.integration);
        assert_eq!(launch.args, vec!["-c", "echo hi"]);
    }
}
