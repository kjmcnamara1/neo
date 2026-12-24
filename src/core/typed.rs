use std::path::Path;

use crate::core::action::Action;
use crate::core::layout::Axis;
use crate::core::shell::ShellOp;

/// Every command name `parse` accepts, aliases included, for completion.
pub const COMMANDS: &[&str] = &[
    "append-output",
    "bd",
    "bdelete",
    "bn",
    "bnext",
    "bp",
    "bprev",
    "bprevious",
    "buffer-delete",
    "cd",
    "close-space",
    "connect",
    "detach",
    "disconnect",
    "e",
    "earlier",
    "edit",
    "edit-query",
    "enew",
    "fmt",
    "format",
    "hsplit",
    "Pack",
    "PackClean",
    "PackInstall",
    "PackRestore",
    "PackSync",
    "PackUpdate",
    "insert-output",
    "inspect",
    "inspect-tree",
    "kill-server",
    "restart",
    "later",
    "lsp-info",
    "lsp-restart",
    "lsp-stop",
    "lua",
    "move",
    "noh",
    "nohlsearch",
    "o",
    "open",
    "pipe",
    "pipe-to",
    "pwd",
    "q",
    "qa",
    "quit",
    "quit-all",
    "quit-session",
    "reload",
    "reload-all",
    "reload-config",
    "rename",
    "rename-space",
    "rename-terminal",
    "run-shell-command",
    "set",
    "sh",
    "sp",
    "space",
    "split",
    "term",
    "terminal",
    "version",
    "vs",
    "vsplit",
    "w",
    "wa",
    "workspace",
    "wq",
    "write",
    "write-all",
    "write-quit",
    "write-raw",
    "x",
];

/// Whether the command's argument is a file path.
pub fn takes_path(name: &str) -> bool {
    matches!(
        name,
        "w" | "write"
            | "write-raw"
            | "e"
            | "edit"
            | "o"
            | "open"
            | "sp"
            | "split"
            | "hsplit"
            | "vs"
            | "vsplit"
            | "space"
            | "workspace"
            | "move"
    )
}

fn join_cmd(sub: &str, args: &str) -> String {
    if args.is_empty() {
        sub.to_string()
    } else {
        format!("{sub} {args}")
    }
}

/// Parses a `:` command line into the actions it runs, in order.
pub fn parse(line: &str) -> Result<Vec<Action>, String> {
    let line_start = line.trim_start();
    let line = line_start.trim_end();
    if let Some(sub) = crate::core::substitute::parse(line) {
        return Ok(vec![Action::Substitute(sub?)]);
    }
    let (name, args, raw_args) = match line_start.split_once(char::is_whitespace) {
        Some((n, a)) => (n, a.trim(), a.trim_start()),
        None => (line, "", ""),
    };
    let (name, force) = match name.strip_suffix('!') {
        Some(n) => (n, true),
        None => (name, false),
    };
    let tilde = |p: &str| crate::paths::expand_tilde(Path::new(p));
    let path = || (!args.is_empty()).then(|| tilde(args));
    let split = |axis: Axis| {
        let mut v = vec![Action::SplitPane(axis)];
        v.extend(path().map(|path| Action::OpenFile { path, force: false }));
        Ok(v)
    };
    let name_arg = || (!args.is_empty()).then(|| args.to_string());
    let shell = |op| {
        Ok(vec![Action::Shell {
            op,
            cmd: args.to_string(),
        }])
    };
    let count = || {
        if args.is_empty() {
            Ok(1)
        } else {
            args.parse::<usize>()
                .map_err(|_| format!("invalid count: {args}"))
        }
    };
    match name {
        "w" | "write" => {
            if args == "--no-format" {
                Ok(vec![Action::WriteRaw { path: None }])
            } else if let Some(rest) = args.strip_prefix("--no-format ") {
                let p = rest.trim();
                Ok(vec![Action::WriteRaw {
                    path: (!p.is_empty()).then(|| tilde(p)),
                }])
            } else {
                Ok(vec![Action::Write { path: path() }])
            }
        }
        "write-raw" => Ok(vec![Action::WriteRaw { path: path() }]),
        "enew" => Ok(vec![Action::NewBuffer { force }]),
        "cd" => Ok(vec![Action::ChangeDir(path())]),
        "pwd" => Ok(vec![Action::Pwd]),
        "version" => Ok(vec![Action::Version]),
        "move" => match path() {
            Some(to) => Ok(vec![Action::MoveFile(to)]),
            None => Err("usage: :move <path>".to_string()),
        },
        "wa" | "write-all" => Ok(vec![Action::WriteAll]),
        "wq" | "x" | "write-quit" => Ok(vec![Action::WriteQuit { force }]),
        "q" | "quit" => Ok(vec![Action::ClosePane { force }]),
        // Like tmux, quitting detaches: `neo --kill-server` ends the server.
        "qa" | "quit-all" | "quit-session" => Ok(vec![Action::Detach]),
        "e" | "edit" | "o" | "open" => path()
            .map(|path| vec![Action::OpenFile { path, force }])
            .ok_or_else(|| "missing path".to_string()),
        "sp" | "split" | "hsplit" => split(Axis::Column),
        "vs" | "vsplit" => split(Axis::Row),
        "close-space" => Ok(vec![Action::CloseSpace { force }]),
        "space" | "workspace" if args.is_empty() => Err("usage: :space <name-or-path>".to_string()),
        "space" | "workspace" => Ok(vec![Action::SwitchSpace(
            tilde(args).to_string_lossy().into_owned(),
        )]),
        "connect" => {
            let mut parts = args.split_whitespace();
            let Some(target) = parts.next() else {
                return Err("usage: :connect <host> [session]".to_string());
            };
            let session = parts.next().map(str::to_string);
            Ok(vec![Action::ConnectRemote {
                target: target.to_string(),
                session,
                command: None,
            }])
        }
        "disconnect" if args.is_empty() => Err("usage: :disconnect <name>".to_string()),
        "disconnect" => Ok(vec![Action::DisconnectRemote(args.to_string())]),
        "detach" => Ok(vec![Action::Detach]),
        "kill-server" => Ok(vec![Action::KillServer { force }]),
        "restart" => Ok(vec![Action::RestartServer]),
        "set" => {
            let usage = || "usage: :set <option> <value>".to_string();
            let (n, v) = match raw_args.split_once('=') {
                Some((n, v)) => {
                    let n = n.trim();
                    let v = if n == "listchars" {
                        v.trim_start()
                    } else {
                        v.trim()
                    };
                    (n, v)
                }
                // `:set cursorline` turns an on/off option on.
                None if crate::core::options::is_bool_option(args) => (args, "true"),
                None => {
                    let (n, v) = raw_args.split_once(char::is_whitespace).ok_or_else(usage)?;
                    let n = n.trim();
                    let v = if n == "listchars" {
                        v.trim_start()
                    } else {
                        v.trim()
                    };
                    (n, v)
                }
            };
            let allow_spaces = matches!(n, "commentstring" | "listchars");
            if n.is_empty()
                || (v.is_empty() && !allow_spaces)
                || (!allow_spaces && v.contains(char::is_whitespace))
            {
                return Err(usage());
            }
            Ok(vec![Action::SetOption {
                name: n.to_string(),
                value: v.to_string(),
            }])
        }
        "pipe" | "pipe-to" | "insert-output" | "append-output" | "run-shell-command" | "sh"
            if args.is_empty() =>
        {
            Err(format!("usage: :{name} <command>"))
        }
        "pipe" => shell(ShellOp::Pipe),
        "pipe-to" => shell(ShellOp::PipeTo),
        "insert-output" => shell(ShellOp::Insert),
        "append-output" => shell(ShellOp::Append),
        "run-shell-command" | "sh" => shell(ShellOp::Run),
        "reload-config" => Ok(vec![Action::ReloadConfig]),
        "noh" | "nohlsearch" => Ok(vec![Action::ClearSearchHighlight]),
        "reload" => Ok(vec![Action::Reload { force }]),
        "reload-all" => Ok(vec![Action::ReloadAll { force }]),
        "lua" if args.is_empty() => Err("usage: :lua <code>".to_string()),
        "lua" => Ok(vec![Action::EvalLua(args.to_string())]),
        "earlier" => Ok(vec![Action::Earlier(count()?)]),
        "format" | "fmt" => Ok(vec![Action::Format]),
        "bn" | "bnext" => Ok(vec![Action::CycleBuffer { forward: true }]),
        "bp" | "bprev" | "bprevious" => Ok(vec![Action::CycleBuffer { forward: false }]),
        "bd" | "bdelete" | "buffer-delete" => Ok(vec![Action::DeleteBuffer {
            target: name_arg(),
            force,
        }]),
        "lsp-info" => Ok(vec![Action::LspInfo]),
        "inspect" => Ok(vec![Action::Inspect { tree: false }]),
        "inspect-tree" => Ok(vec![Action::Inspect { tree: true }]),
        "edit-query" => Ok(vec![Action::EditQuery]),
        "rename" if args.is_empty() => Err("usage: :rename <name>".to_string()),
        "rename" => Ok(vec![Action::LspRename(args.to_string())]),
        "rename-space" => Ok(vec![Action::RenameSpace(name_arg())]),
        "rename-terminal" => Ok(vec![Action::RenameTerminal(name_arg())]),
        "lsp-stop" => Ok(vec![Action::LspStop(name_arg())]),
        "lsp-restart" => Ok(vec![Action::LspRestart(name_arg())]),
        "later" => Ok(vec![Action::Later(count()?)]),
        "term" | "terminal" => Ok(vec![Action::OpenTerminal {
            cmd: name_arg(),
            force,
        }]),
        // The plugin manager's commands (`neo.plugins`); the subcommand
        // (and an optional plugin name) rides along as a plain string.
        "Pack" => Ok(vec![Action::EvalLua(format!(
            "require(\"neo.plugins\").command({args:?})"
        ))]),
        "PackSync" => Ok(vec![Action::EvalLua(format!(
            "require(\"neo.plugins\").command({:?})",
            join_cmd("sync", args)
        ))]),
        "PackInstall" => Ok(vec![Action::EvalLua(format!(
            "require(\"neo.plugins\").command({:?})",
            join_cmd("install", args)
        ))]),
        "PackUpdate" => Ok(vec![Action::EvalLua(format!(
            "require(\"neo.plugins\").command({:?})",
            join_cmd("update", args)
        ))]),
        "PackClean" => Ok(vec![Action::EvalLua(
            "require(\"neo.plugins\").command(\"clean\")".to_string(),
        )]),
        "PackRestore" => Ok(vec![Action::EvalLua(
            "require(\"neo.plugins\").command(\"restore\")".to_string(),
        )]),
        // A capitalised name no built-in claims is a plugin command
        // (`neo.plugins`): loading its plugin runs it. Anything else is
        // unknown, as before.
        _ if name.starts_with(|c: char| c.is_ascii_uppercase()) => {
            Ok(vec![Action::PluginCommand {
                name: name.to_string(),
                args: raw_args.to_string(),
            }])
        }
        // Any action name runs as a command: `:goto_next_buffer`.
        _ if args.is_empty() && !force => match crate::core::bindings::binding_by_name(name) {
            Ok(crate::core::keymap::Binding::Action(a)) => Ok(vec![a]),
            Ok(_) => Err(format!("{name} reads the next key: bind it to a key")),
            Err(_) => Err(format!("unknown command: {name}")),
        },
        _ => Err(format!("unknown command: {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::Action::*;
    use crate::core::layout::Axis;

    #[test]
    fn typed_table() {
        assert_eq!(parse("w").unwrap(), vec![Write { path: None }]);
        assert_eq!(parse("q!").unwrap(), vec![ClosePane { force: true }]);
        assert_eq!(
            parse("vs src/a.rs").unwrap(),
            vec![
                SplitPane(Axis::Row),
                OpenFile {
                    path: "src/a.rs".into(),
                    force: false
                }
            ]
        );
        assert_eq!(parse("earlier 3").unwrap(), vec![Earlier(3)]);
        assert_eq!(
            parse("pipe sort -u | tr a b").unwrap(),
            vec![Shell {
                op: ShellOp::Pipe,
                cmd: "sort -u | tr a b".into()
            }]
        );
        assert_eq!(
            parse("sh ls").unwrap(),
            vec![Shell {
                op: ShellOp::Run,
                cmd: "ls".into()
            }]
        );
        assert_eq!(parse("pipe-to").unwrap_err(), "usage: :pipe-to <command>");
        assert_eq!(parse("rename-space").unwrap(), vec![RenameSpace(None)]);
        assert_eq!(
            parse("rename-space my space").unwrap(),
            vec![RenameSpace(Some("my space".into()))]
        );
        assert_eq!(
            parse("rename-terminal").unwrap(),
            vec![RenameTerminal(None)]
        );
        assert_eq!(
            parse("rename-terminal build logs").unwrap(),
            vec![RenameTerminal(Some("build logs".into()))]
        );
        assert_eq!(parse("e").unwrap_err(), "missing path");
        assert_eq!(parse("frob").unwrap_err(), "unknown command: frob");
        // Action names are commands too, without arguments.
        assert_eq!(
            parse("goto_next_buffer").unwrap(),
            vec![CycleBuffer { forward: true }]
        );
        assert_eq!(
            parse("goto_next_buffer x").unwrap_err(),
            "unknown command: goto_next_buffer"
        );
        assert_eq!(
            parse("find_to_forward").unwrap_err(),
            "find_to_forward reads the next key: bind it to a key"
        );
    }

    #[test]
    fn commands_list_is_complete_and_known() {
        for c in COMMANDS {
            let err = parse(c).err().unwrap_or_default();
            assert!(!err.starts_with("unknown command"), "{c}");
        }
    }

    #[test]
    fn typed_set() {
        let set = |n: &str, v: &str| {
            vec![SetOption {
                name: n.into(),
                value: v.into(),
            }]
        };
        assert_eq!(parse("set tab_width 2").unwrap(), set("tab_width", "2"));
        assert_eq!(parse("set tab_width=2").unwrap(), set("tab_width", "2"));
        assert_eq!(parse("set  tab_width = 2").unwrap(), set("tab_width", "2"));
        assert_eq!(parse("set cursorline").unwrap(), set("cursorline", "true"));
        assert_eq!(
            parse("set commentstring=# %s").unwrap(),
            set("commentstring", "# %s")
        );
        assert_eq!(
            parse("set commentstring=").unwrap(),
            set("commentstring", "")
        );
        assert_eq!(parse("set list").unwrap(), set("list", "true"));
        assert_eq!(
            parse("set listchars=tab:> ,trail:-,nbsp:+").unwrap(),
            set("listchars", "tab:> ,trail:-,nbsp:+")
        );
        assert_eq!(
            parse("set listchars=tab:> ").unwrap(),
            set("listchars", "tab:> ")
        );
        assert_eq!(
            parse("set listchars tab:> ").unwrap(),
            set("listchars", "tab:> ")
        );
        assert_eq!(parse("set listchars=").unwrap(), set("listchars", ""));
        for bad in ["set", "set tab_width", "set a b c", "set =2", "set a="] {
            assert_eq!(
                parse(bad).unwrap_err(),
                "usage: :set <option> <value>",
                "{bad}"
            );
        }
    }

    #[test]
    fn typed_more() {
        assert_eq!(
            parse("  write  a b.txt ").unwrap(),
            vec![Write {
                path: Some("a b.txt".into())
            }]
        );
        assert_eq!(parse("wq!").unwrap(), vec![WriteQuit { force: true }]);
        assert_eq!(parse("x").unwrap(), vec![WriteQuit { force: false }]);
        assert_eq!(parse("qa").unwrap(), vec![Detach]);
        assert_eq!(parse("quit-session!").unwrap(), vec![Detach]);
        assert_eq!(parse("sp").unwrap(), vec![SplitPane(Axis::Column)]);
        assert_eq!(
            parse("hsplit f").unwrap(),
            vec![
                SplitPane(Axis::Column),
                OpenFile {
                    path: "f".into(),
                    force: false
                }
            ]
        );
        assert_eq!(
            parse("close-space!").unwrap(),
            vec![CloseSpace { force: true }]
        );
        assert_eq!(parse("detach").unwrap(), vec![Detach]);
        assert_eq!(
            parse("kill-server").unwrap(),
            vec![KillServer { force: false }]
        );
        assert_eq!(
            parse("kill-server!").unwrap(),
            vec![KillServer { force: true }]
        );
        assert_eq!(parse("restart").unwrap(), vec![RestartServer]);
        assert_eq!(parse("later").unwrap(), vec![Later(1)]);
        assert_eq!(
            parse("open x").unwrap(),
            vec![OpenFile {
                path: "x".into(),
                force: false
            }]
        );
        assert_eq!(
            parse("e! x").unwrap(),
            vec![OpenFile {
                path: "x".into(),
                force: true
            }]
        );
        assert_eq!(parse("later x").unwrap_err(), "invalid count: x");
        assert_eq!(
            parse("term").unwrap(),
            vec![OpenTerminal {
                cmd: None,
                force: false
            }]
        );
        assert_eq!(
            parse("term!").unwrap(),
            vec![OpenTerminal {
                cmd: None,
                force: true
            }]
        );
        assert_eq!(
            parse("terminal ls -la").unwrap(),
            vec![OpenTerminal {
                cmd: Some("ls -la".into()),
                force: false
            }]
        );
        assert_eq!(
            parse("bd").unwrap(),
            vec![DeleteBuffer {
                target: None,
                force: false
            }]
        );
        assert_eq!(
            parse("bd!").unwrap(),
            vec![DeleteBuffer {
                target: None,
                force: true
            }]
        );
        assert_eq!(
            parse("bdelete a.rs").unwrap(),
            vec![DeleteBuffer {
                target: Some("a.rs".into()),
                force: false
            }]
        );
        assert_eq!(
            parse("buffer-delete! 3").unwrap(),
            vec![DeleteBuffer {
                target: Some("3".into()),
                force: true
            }]
        );
        assert_eq!(parse("space").unwrap_err(), "usage: :space <name-or-path>");
        assert_eq!(
            parse("space proj").unwrap(),
            vec![SwitchSpace("proj".into())]
        );
        assert_eq!(
            parse("workspace ../other").unwrap(),
            vec![SwitchSpace("../other".into())]
        );
        assert_eq!(
            parse("connect").unwrap_err(),
            "usage: :connect <host> [session]"
        );
        assert_eq!(
            parse("connect dev").unwrap(),
            vec![ConnectRemote {
                target: "dev".into(),
                session: None,
                command: None,
            }]
        );
        assert_eq!(
            parse("connect user@dev work").unwrap(),
            vec![ConnectRemote {
                target: "user@dev".into(),
                session: Some("work".into()),
                command: None,
            }]
        );
        assert_eq!(
            parse("disconnect").unwrap_err(),
            "usage: :disconnect <name>"
        );
        assert_eq!(
            parse("disconnect dev").unwrap(),
            vec![DisconnectRemote("dev".into())]
        );
        // `~` expands against HOME in every path argument.
        let home = crate::paths::expand_tilde(std::path::Path::new("~"));
        assert_eq!(
            parse("e ~/notes.md").unwrap(),
            vec![OpenFile {
                path: home.join("notes.md"),
                force: false
            }]
        );
        assert_eq!(parse("cd ~").unwrap(), vec![ChangeDir(Some(home.clone()))]);
        assert_eq!(
            parse("w --no-format").unwrap(),
            vec![WriteRaw { path: None }]
        );
        assert_eq!(
            parse("w --no-format out.txt").unwrap(),
            vec![WriteRaw {
                path: Some("out.txt".into())
            }]
        );
        assert_eq!(
            parse("write-raw a.txt").unwrap(),
            vec![WriteRaw {
                path: Some("a.txt".into())
            }]
        );
        assert_eq!(parse("enew").unwrap(), vec![NewBuffer { force: false }]);
        assert_eq!(parse("enew!").unwrap(), vec![NewBuffer { force: true }]);
        assert_eq!(parse("version").unwrap(), vec![Version]);
    }

    #[test]
    fn typed_plugins() {
        assert_eq!(
            parse("Pack").unwrap(),
            vec![EvalLua(
                "require(\"neo.plugins\").command(\"\")".to_string()
            )]
        );
        assert_eq!(
            parse("Pack sync").unwrap(),
            vec![EvalLua(
                "require(\"neo.plugins\").command(\"sync\")".to_string()
            )]
        );
        assert_eq!(
            parse("PackUpdate foo").unwrap(),
            vec![EvalLua(
                "require(\"neo.plugins\").command(\"update foo\")".to_string()
            )]
        );
        assert_eq!(
            parse("PackClean").unwrap(),
            vec![EvalLua(
                "require(\"neo.plugins\").command(\"clean\")".to_string()
            )]
        );
        // A capitalised unknown name is a plugin command; a lowercase
        // typo still errors (see `typed_table`).
        assert_eq!(
            parse("Zap now please").unwrap(),
            vec![PluginCommand {
                name: "Zap".into(),
                args: "now please".into()
            }]
        );
        assert_eq!(
            parse("Zap").unwrap(),
            vec![PluginCommand {
                name: "Zap".into(),
                args: String::new()
            }]
        );
    }
}
