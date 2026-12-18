//! The plugin manager (`runtime/lua/neo/plugins.lua`), driven through a
//! session that loads the repo's system runtime, with local directory
//! plugins and local git repositories.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::action::Action;
use crate::core::action::tests::{Fx, fx};
use crate::core::keyparse::parse_keys;

fn has_git() -> bool {
    let ok = Command::new("git").arg("--version").output().is_ok();
    if !ok {
        eprintln!("skipping: git not found");
    }
    ok
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A committed repo holding `files`; returns (path, HEAD).
fn repo(dir: &Path, files: &[(&str, &str)]) -> (PathBuf, String) {
    std::fs::create_dir_all(dir).unwrap();
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    git(dir, &["init", "-q"]);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "init"]);
    (dir.to_path_buf(), git(dir, &["rev-parse", "HEAD"]))
}

fn commit_more(dir: &Path, path: &str, text: &str) -> String {
    std::fs::write(dir.join(path), text).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "more"]);
    git(dir, &["rev-parse", "HEAD"])
}

fn q(p: &Path) -> String {
    format!("{:?}", p.display().to_string())
}

/// An `Fx` whose config dir holds `init`, loaded via `load_config`.
fn bx_with_init(init: &str) -> (Fx, PathBuf) {
    let runtime = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime"));
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime);
    let dir = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("init.lua"), init).unwrap();
    f.s.load_config(dir.clone());
    assert!(f.s.runtime_errors.is_empty(), "{:?}", f.s.runtime_errors);
    assert!(
        f.win().message.as_ref().is_none_or(|m| !m.error),
        "{:?}",
        f.win().message
    );
    (f, dir)
}

/// A local (non-git) plugin directory `root/<name>/` holding `files`.
fn local_plugin(root: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = root.join(name);
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

fn lua(f: &mut Fx, code: &str) -> Result<(), String> {
    f.s.apply(f.w, Action::EvalLua(code.to_string()))
        .map_err(|e| e.to_string())
}

fn press(f: &mut Fx, keys: &str) {
    for k in parse_keys(keys).unwrap() {
        f.s.handle_key(f.w, k);
    }
    assert!(
        f.win().message.as_ref().is_none_or(|m| !m.error),
        "{:?}",
        f.win().message
    );
}

#[test]
fn start_plugin_from_dir_loads_with_config_and_opts() {
    let tmp = tempfile::tempdir().unwrap();
    let mine = local_plugin(
        &tmp.path().join("plugs"),
        "mine",
        &[(
            "plugin/mine.lua",
            "_G.order = _G.order or {}\n\
             _G.order[#_G.order + 1] = 'plugin'\n\
             neo.keys.normal['Z'] = ':vsplit'",
        )],
    );
    let init = format!(
        "require('neo.plugins').setup({{ \
           {{ dir = {}, opts = {{ x = 3 }}, \
              config = function(p, opts) \
                _G.order[#_G.order + 1] = 'config' \
                _G.mine_opts = opts.x \
                assert(p.name == 'mine') \
              end }}, \
         }})",
        q(&mine)
    );
    let (mut f, _cfg) = bx_with_init(&init);
    lua(
        &mut f,
        "assert(table.concat(_G.order, ',') == 'plugin,config', table.concat(_G.order, ','))\
         assert(_G.mine_opts == 3)\
         assert(require('neo.plugins').get('mine').loaded)",
    )
    .unwrap();
    // The plugin file's own binding works.
    press(&mut f, "Z");
    assert_eq!(f.win().layout.panes().len(), 2);
}

#[test]
fn lazy_keys_load_on_demand_and_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let pdir = local_plugin(
        &tmp.path().join("plugs"),
        "lazyplug",
        &[(
            "plugin/lazyplug.lua",
            "neo.keys.normal['Q'] = function() _G.zred = true end",
        )],
    );
    let init = format!(
        "require('neo.plugins').setup({{ \
           {{ dir = {}, keys = {{ \
              {{ 'space z', function() _G.zapped = true end }}, \
              'Q', \
            }}, \
              config = function() _G.lazy_cfg = true end }}, \
         }})",
        q(&pdir)
    );
    let (mut f, _cfg) = bx_with_init(&init);
    lua(
        &mut f,
        "assert(not _G.lazy_cfg)\
         assert(not require('neo.plugins').get('lazyplug').loaded)",
    )
    .unwrap();
    // The handler form: loads, then runs the handler.
    press(&mut f, "space z");
    lua(
        &mut f,
        "assert(_G.lazy_cfg and _G.zapped)\
         assert(require('neo.plugins').get('lazyplug').loaded)",
    )
    .unwrap();
    // The string form: the plugin's own Q binding (installed by its
    // plugin file when the load above sourced it) is re-dispatched to.
    press(&mut f, "Q");
    lua(&mut f, "assert(_G.zred)").unwrap();
}

#[test]
fn ft_trigger_loads_on_filetype() {
    let tmp = tempfile::tempdir().unwrap();
    let pdir = local_plugin(
        tmp.path(),
        "ftplug",
        &[(
            "plugin/ftplug.lua",
            "_G.ft_loaded = true\n\
             neo.on('FileType', { pattern = 'lua', callback = function(ev) \
               _G.ft_seen = ev.path end })",
        )],
    );
    let init = format!(
        "require('neo.plugins').setup({{ {{ dir = {}, ft = 'lua' }} }})",
        q(&pdir)
    );
    let (mut f, _cfg) = bx_with_init(&init);
    lua(&mut f, "assert(not _G.ft_loaded)").unwrap();
    let file = f._tmp.path().join("proj/x.lua");
    std::fs::write(&file, "print(1)\n").unwrap();
    f.do_(Action::OpenFile {
        path: file,
        force: false,
    });
    f.s.update_syntax();
    lua(
        &mut f,
        "assert(_G.ft_loaded)\
         assert(require('neo.plugins').get('ftplug').loaded)\
         assert(_G.ft_seen and _G.ft_seen:match('x%.lua$'), 'loaded plugin sees the triggering FileType')",
    )
    .unwrap();
}

#[test]
fn setup_errors_show_at_startup() {
    let runtime = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime"));
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime);
    let dir = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("init.lua"),
        "require('neo.plugins').setup({ { dir = '/nonexistent/neo-plug' } })",
    )
    .unwrap();
    f.s.load_config(dir);
    assert!(
        f.s.runtime_errors
            .iter()
            .any(|e| e.starts_with("plugins: neo-plug: not installed")),
        "{:?}",
        f.s.runtime_errors
    );
}

#[test]
fn module_trigger_loads_and_requires() {
    let tmp = tempfile::tempdir().unwrap();
    let pdir = local_plugin(
        tmp.path(),
        "modplug",
        &[("lua/zmod.lua", "return { v = 7 }")],
    );
    let init = format!(
        "require('neo.plugins').setup({{ \
           {{ dir = {}, lazy = true, main = 'zmod', \
              config = function() _G.z_cfg = true end }} }})",
        q(&pdir)
    );
    let (mut f, _cfg) = bx_with_init(&init);
    lua(
        &mut f,
        "assert(not _G.z_cfg)\
         local m = require('zmod')\
         assert(m.v == 7)\
         assert(_G.z_cfg, 'config ran on module load')\
         assert(require('neo.plugins').get('modplug').loaded)",
    )
    .unwrap();
}

#[test]
fn opts_main_setup_runs_without_config() {
    let tmp = tempfile::tempdir().unwrap();
    let pdir = local_plugin(
        tmp.path(),
        "mainplug",
        &[(
            "lua/cp.lua",
            "local M = {}\nfunction M.setup(o) _G.cpx = o.x end\nreturn M",
        )],
    );
    let init = format!(
        "require('neo.plugins').setup({{ \
           {{ dir = {}, name = 'mainplug', main = 'cp', opts = {{ x = 42 }} }} }})",
        q(&pdir)
    );
    let (mut f, _cfg) = bx_with_init(&init);
    lua(&mut f, "assert(_G.cpx == 42)").unwrap();
}

#[test]
fn dependencies_load_first() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("plugs");
    for (name, extra) in [("aaa", ""), ("bbb", ", dependencies = { 'aaa' }")] {
        local_plugin(
            &root,
            name,
            &[(
                "plugin/p.lua",
                &format!(
                    "_G.dep_order = _G.dep_order or {{}}\n_G.dep_order[#_G.dep_order + 1] = '{name}'"
                ),
            )],
        );
        let _ = extra;
    }
    let init = format!(
        "require('neo.plugins').setup({{ \
           {{ dir = {}, name = 'bbb', dependencies = {{ {{ dir = {}, name = 'aaa' }} }} }} }})",
        q(&root.join("bbb")),
        q(&root.join("aaa"))
    );
    let (mut f, _cfg) = bx_with_init(&init);
    lua(
        &mut f,
        "assert(table.concat(_G.dep_order, ',') == 'aaa,bbb', table.concat(_G.dep_order, ','))",
    )
    .unwrap();
}

#[test]
fn cmd_trigger_loads_and_runs_handler() {
    let tmp = tempfile::tempdir().unwrap();
    let pdir = local_plugin(
        tmp.path(),
        "cmdplug",
        &[(
            "plugin/cmdplug.lua",
            "require('neo.plugins').register_command('Zap', function(args) _G.zap = args end)",
        )],
    );
    let init = format!(
        "require('neo.plugins').setup({{ {{ dir = {}, cmd = 'Zap' }} }})",
        q(&pdir)
    );
    let (mut f, _cfg) = bx_with_init(&init);
    lua(
        &mut f,
        "assert(not require('neo.plugins').get('cmdplug').loaded)",
    )
    .unwrap();
    let actions = crate::core::typed::parse("Zap hi there").unwrap();
    f.do_(actions.into_iter().next().unwrap());
    lua(
        &mut f,
        "assert(_G.zap == 'hi there', tostring(_G.zap))\
         assert(require('neo.plugins').get('cmdplug').loaded)",
    )
    .unwrap();
}

#[test]
fn neo_system_inside_init_and_roots_exposed() {
    let tmp = tempfile::tempdir().unwrap();
    let plugs = tmp.path().join("plugs");
    let runtime = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime"));
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime);
    f.s.set_plugins_dir(plugs.clone());
    let dir = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("init.lua"),
        format!(
            "assert(neo.plugin_root == {0})\n\
             assert(neo.config_dir == {1})\n\
             assert(neo.system({{ 'true' }}).status == 0)\n\
             assert(neo.system({{ 'false' }}).status ~= 0)\n\
             assert(neo.system({{ 'true' }}, {{ cwd = '/tmp' }}).status == 0)\n\
             _G.sysok = true",
            q(&plugs),
            q(&dir)
        ),
    )
    .unwrap();
    f.s.load_config(dir);
    assert!(
        f.win().message.as_ref().is_none_or(|m| !m.error),
        "{:?}",
        f.win().message
    );
    lua(&mut f, "assert(_G.sysok)").unwrap();
}

#[test]
fn git_install_lock_update_restore_and_clean() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin");
    let (origin, head1) = repo(
        &origin,
        &[
            ("plugin/gp.lua", "_G.gp_loaded = true"),
            ("lua/gpmod.lua", "return {}"),
        ],
    );
    let root = tmp.path().join("plugs");
    let init = format!(
        "require('neo.plugins').setup({{ {{ url = {}, name = 'gp' }} }}, \
           {{ root = {} }})",
        q(&origin),
        q(&root)
    );
    let (mut f, cfg) = bx_with_init(&init);
    // Cloned into the root, loaded as a start plugin, lockfile written.
    let cloned = root.join("gp");
    assert!(cloned.join(".git").exists());
    assert_eq!(git(&cloned, &["rev-parse", "HEAD"]), head1);
    let lock = std::fs::read_to_string(cfg.join("pack-lock.json")).unwrap();
    assert!(lock.contains(&head1), "{lock}");
    assert!(lock.contains("\"gp\""), "{lock}");
    lua(
        &mut f,
        "assert(_G.gp_loaded)\
         assert(require('neo.plugins').get('gp').loaded)\
         assert(require('gpmod'))",
    )
    .unwrap();

    // Advance the origin; update moves the clone and rewrites the lock.
    let head2 = commit_more(&origin, "plugin/gp.lua", "_G.gp_loaded = true -- v2");
    lua(
        &mut f,
        "local s = require('neo.plugins').update()\
         assert(#s.updated == 1 and s.updated[1] == 'gp', 'updated')",
    )
    .unwrap();
    assert_eq!(git(&cloned, &["rev-parse", "HEAD"]), head2);
    let lock = std::fs::read_to_string(cfg.join("pack-lock.json")).unwrap();
    assert!(lock.contains(&head2), "{lock}");

    // Restore checks the locked commit back out after a manual move.
    git(&cloned, &["checkout", "-q", &head1]);
    assert_eq!(git(&cloned, &["rev-parse", "HEAD"]), head1);
    lua(
        &mut f,
        "local s = require('neo.plugins').restore()\
         assert(#s.restored == 1, 'restored')",
    )
    .unwrap();
    assert_eq!(git(&cloned, &["rev-parse", "HEAD"]), head2);

    // Clean removes stray dirs under the root, keeps spec plugins.
    let stray = root.join("stray");
    std::fs::create_dir_all(&stray).unwrap();
    std::fs::write(stray.join("f.txt"), "x").unwrap();
    lua(
        &mut f,
        "local s = require('neo.plugins').clean()\
         assert(#s.removed == 1 and s.removed[1] == 'stray')",
    )
    .unwrap();
    assert!(!stray.exists());
    assert!(cloned.exists());
}

#[test]
fn disabled_git_plugin_is_not_installed() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (origin, _head) = repo(&tmp.path().join("origin"), &[("plugin/x.lua", "")]);
    let root = tmp.path().join("plugs");
    let init = format!(
        "require('neo.plugins').setup({{ \
           {{ url = {}, name = 'offplug', enabled = false }} }}, \
           {{ root = {} }})",
        q(&origin),
        q(&root)
    );
    let (mut f, _cfg) = bx_with_init(&init);
    assert!(!root.join("offplug").exists());
    lua(
        &mut f,
        "local p = require('neo.plugins').get('offplug')\
         assert(p.disabled and not p.installed and not p.loaded)",
    )
    .unwrap();
}

#[test]
fn lazy_status_command_opens_a_float() {
    let tmp = tempfile::tempdir().unwrap();
    let pdir = local_plugin(tmp.path(), "mine", &[("plugin/mine.lua", "")]);
    let init = format!(
        "require('neo.plugins').setup({{ {{ dir = {} }} }})",
        q(&pdir)
    );
    let (mut f, _cfg) = bx_with_init(&init);
    lua(&mut f, "require('neo.plugins').command('')").unwrap();
    let panels = f.win().layout.panels();
    assert_eq!(panels.len(), 1, "status float opened");
    let text: Vec<String> = f
        .win()
        .layout
        .panes()
        .iter()
        .filter_map(|pane| {
            let buf = f.s.pane(*pane)?.buffer;
            Some(f.s.buffer(buf)?.text.to_string())
        })
        .collect();
    assert!(
        text.iter()
            .any(|t| t.contains("mine") && t.contains("loaded")),
        "{text:?}"
    );
    // `q` in the float closes it (buffer-local key).
    press(&mut f, "q");
    assert!(
        f.win().layout.panels().is_empty(),
        "q closes the status float"
    );
}

#[test]
fn runtime_dirs_include_installed_plugin_dirs_sorted() {
    let mut f = fx(80, 24);
    let root = f._tmp.path().join("plugs");
    for name in ["bbb", "aaa"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
    }
    std::fs::write(root.join("afile"), "x").unwrap();
    f.s.set_plugins_dir(root.clone());
    let dirs = f.s.runtime_dirs();
    let pos = |name: &str| {
        dirs.iter()
            .position(|d| d == &root.join(name))
            .unwrap_or_else(|| panic!("{name} in {dirs:?}"))
    };
    assert!(pos("aaa") < pos("bbb"), "{dirs:?}");
    assert!(!dirs.contains(&root.join("afile")));
}

/// `bx_with_init("")` plus `setup(spec, { root })` run from Lua, so setup
/// errors land in `M.errors` instead of failing `bx_with_init`.
fn bx_setup(specs: &str, root: &Path) -> (Fx, PathBuf) {
    let (mut f, cfg) = bx_with_init("");
    let code = format!(
        "require('neo.plugins').setup({{ {specs} }}, {{ root = {} }})",
        q(root)
    );
    lua(&mut f, &code).unwrap();
    (f, cfg)
}

fn errors_mention(f: &mut Fx, needle: &str) {
    let code = format!(
        "local e = table.concat(require('neo.plugins').errors, '\\n')\
         assert(e:find({}, 1, true), e)",
        q(Path::new(needle))
    );
    lua(f, &code).unwrap();
}

#[test]
fn corrupt_lockfile_survives_clean_byte_for_byte() {
    let tmp = tempfile::tempdir().unwrap();
    let mine = local_plugin(tmp.path(), "mine", &[("plugin/mine.lua", "")]);
    let root = tmp.path().join("plugs");
    std::fs::create_dir_all(&root).unwrap();
    let (mut f, cfg) = bx_with_init("");
    let lockfile = cfg.join("pack-lock.json");
    let corrupt = "{ \"gp\": { \"commit\": \"abc\" ,, oops\n";
    std::fs::write(&lockfile, corrupt).unwrap();
    let code = format!(
        "require('neo.plugins').setup({{ {{ dir = {} }} }}, {{ root = {} }})",
        q(&mine),
        q(&root)
    );
    lua(&mut f, &code).unwrap();
    lua(&mut f, "require('neo.plugins').command('clean')").unwrap();
    assert_eq!(std::fs::read_to_string(&lockfile).unwrap(), corrupt);
    lua(&mut f, "assert(require('neo.plugins').lock_bad)").unwrap();
    errors_mention(&mut f, &lockfile.display().to_string());
}

#[test]
fn failed_lockfile_write_leaves_the_old_one() {
    let tmp = tempfile::tempdir().unwrap();
    let mine = local_plugin(tmp.path(), "mine", &[("plugin/mine.lua", "")]);
    let root = tmp.path().join("plugs");
    std::fs::create_dir_all(&root).unwrap();
    let (mut f, cfg) = bx_with_init("");
    let lockfile = cfg.join("pack-lock.json");
    // Not save_lock's own formatting, so any rewrite changes the bytes.
    let old = "{\"stale\":{\"commit\":\"abc\"}}";
    std::fs::write(&lockfile, old).unwrap();
    // The temp file can't be created: the write fails before the rename.
    std::fs::create_dir_all(cfg.join("pack-lock.json.tmp")).unwrap();
    let code = format!(
        "require('neo.plugins').setup({{ {{ dir = {} }} }}, {{ root = {} }})",
        q(&mine),
        q(&root)
    );
    lua(&mut f, &code).unwrap();
    lua(&mut f, "require('neo.plugins').clean()").unwrap();
    assert_eq!(std::fs::read_to_string(&lockfile).unwrap(), old);
    errors_mention(&mut f, "lockfile");
}

#[test]
fn update_refuses_a_checkout_with_uncommitted_edits() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (origin, head1) = repo(&tmp.path().join("origin"), &[("plugin/gp.lua", "")]);
    let root = tmp.path().join("plugs");
    let init = format!(
        "require('neo.plugins').setup({{ {{ url = {}, name = 'gp' }} }}, {{ root = {} }})",
        q(&origin),
        q(&root)
    );
    let (mut f, _cfg) = bx_with_init(&init);
    let cloned = root.join("gp");
    std::fs::write(cloned.join("plugin/gp.lua"), "-- my edit").unwrap();
    commit_more(&origin, "plugin/gp.lua", "-- v2");
    lua(
        &mut f,
        "local s = require('neo.plugins').update()\
         assert(#s.updated == 0 and #s.errors == 1, table.concat(s.errors, '\\n'))\
         assert(s.errors[1]:find('^gp: .*uncommitted'), s.errors[1])",
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(cloned.join("plugin/gp.lua")).unwrap(),
        "-- my edit"
    );
    assert_eq!(git(&cloned, &["rev-parse", "HEAD"]), head1);
}

#[test]
fn lockfile_with_non_table_entries_is_bad() {
    let tmp = tempfile::tempdir().unwrap();
    let mine = local_plugin(tmp.path(), "mine", &[("plugin/mine.lua", "")]);
    let root = tmp.path().join("plugs");
    std::fs::create_dir_all(&root).unwrap();
    let (mut f, cfg) = bx_with_init("");
    let lockfile = cfg.join("pack-lock.json");
    let odd = "{\"gp\": 1}";
    std::fs::write(&lockfile, odd).unwrap();
    let specs = format!("{{ dir = {} }}", q(&mine));
    let code = format!(
        "require('neo.plugins').setup({{ {specs} }}, {{ root = {} }})\
         require('neo.plugins').restore()",
        q(&root)
    );
    lua(&mut f, &code).unwrap();
    lua(&mut f, "require('neo.plugins').clean()").unwrap();
    assert_eq!(std::fs::read_to_string(&lockfile).unwrap(), odd);
    lua(&mut f, "assert(require('neo.plugins').lock_bad)").unwrap();
}

#[test]
fn bad_lockfile_is_reported_once_at_setup() {
    let tmp = tempfile::tempdir().unwrap();
    let mine = local_plugin(tmp.path(), "mine", &[("plugin/mine.lua", "")]);
    let root = tmp.path().join("plugs");
    std::fs::create_dir_all(&root).unwrap();
    let (mut f, cfg) = bx_with_init("");
    std::fs::write(cfg.join("pack-lock.json"), "{ oops").unwrap();
    let code = format!(
        "require('neo.plugins').setup({{ {{ dir = {} }} }}, {{ root = {} }})\
         local n = 0 \
         for _, e in ipairs(require('neo.plugins').errors) do \
           if e:find('lockfile', 1, true) then n = n + 1 end \
         end \
         assert(n == 1, table.concat(require('neo.plugins').errors, '\\n'))",
        q(&mine),
        q(&root)
    );
    lua(&mut f, &code).unwrap();
    // A later command that can't save says so again.
    lua(
        &mut f,
        "local before = #require('neo.plugins').errors \
         require('neo.plugins').clean() \
         assert(#require('neo.plugins').errors == before + 1)",
    )
    .unwrap();
}

#[test]
fn clean_keeps_a_dir_plugin_under_the_root_with_another_name() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("plugs");
    let dir = local_plugin(&root, "checkout", &[("plugin/x.lua", "")]);
    let specs = format!("{{ dir = {}, name = 'renamed' }}", q(&dir));
    let (mut f, _cfg) = bx_setup(&specs, &root);
    lua(
        &mut f,
        "local s = require('neo.plugins').clean()\
         assert(#s.removed == 0, table.concat(s.removed, ','))",
    )
    .unwrap();
    assert!(dir.join("plugin/x.lua").exists());
}

#[test]
fn install_never_removes_a_non_git_directory_with_files() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (origin, _head) = repo(&tmp.path().join("origin"), &[("plugin/gp.lua", "")]);
    let root = tmp.path().join("plugs");
    let mine = local_plugin(&root, "gp", &[("notes.txt", "mine")]);
    // An empty directory in the way is fine to clone over.
    std::fs::create_dir_all(root.join("empty")).unwrap();
    let specs = format!(
        "{{ url = {o}, name = 'gp' }}, {{ url = {o}, name = 'empty' }}",
        o = q(&origin)
    );
    let (mut f, _cfg) = bx_setup(&specs, &root);
    assert_eq!(
        std::fs::read_to_string(mine.join("notes.txt")).unwrap(),
        "mine"
    );
    assert!(!mine.join(".git").exists());
    assert!(root.join("empty/.git").exists());
    errors_mention(&mut f, "gp: ");
}

#[test]
fn dirty_clone_survives_a_forced_reinstall() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (origin, _head) = repo(&tmp.path().join("origin"), &[("plugin/gp.lua", "")]);
    let root = tmp.path().join("plugs");
    std::fs::create_dir_all(&root).unwrap();
    let clone = root.join("gp");
    git(&root, &["clone", "-q", &origin.display().to_string(), "gp"]);
    std::fs::write(clone.join("plugin/gp.lua"), "-- local edit").unwrap();
    // An unreadable `.git` makes the clone look uninstalled, which is
    // what sends install_one to replace it.
    use std::os::unix::fs::PermissionsExt;
    let dotgit = clone.join(".git");
    std::fs::set_permissions(&dotgit, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&dotgit).is_ok() {
        eprintln!("skipping: running as root");
        std::fs::set_permissions(&dotgit, std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let specs = format!("{{ url = {}, name = 'gp' }}", q(&origin));
    let (mut f, _cfg) = bx_setup(&specs, &root);
    lua(&mut f, "require('neo.plugins').command('install gp')").unwrap();
    std::fs::set_permissions(&dotgit, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        std::fs::read_to_string(clone.join("plugin/gp.lua")).unwrap(),
        "-- local edit"
    );
    errors_mention(&mut f, "gp: ");
}
