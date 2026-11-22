//! `neo --install-grammar`: fetches grammar repos with `git`, builds them
//! with the `tree-sitter` CLI and installs `site/parser/<lang>.so` plus
//! `site/queries/<lang>/`. Sources are the user's `[grammar.*]` entries,
//! else nvim-treesitter's pinned `parsers.lua`. Tools are spawned with
//! explicit argument vectors, never through a shell.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};

use mlua::{Lua, LuaOptions, StdLib, Table, Value};

use crate::config::GrammarSpec;
use crate::syntax::language::valid_lang_name;
use crate::syntax::queries::required_inherits;

pub const NVIM_TREESITTER_REV: &str = "9a168f6357ed21c3a636e1727bc7d382abc451b8";
pub const NVIM_TREESITTER_URL: &str = "https://github.com/nvim-treesitter/nvim-treesitter";
pub const NVIM_TS_TEXTOBJECTS_REV: &str = "5c7b0263797dfd1bd6202f2b219f3b53a80b2187";
pub const NVIM_TS_TEXTOBJECTS_URL: &str =
    "https://github.com/nvim-treesitter/nvim-treesitter-textobjects";

pub struct Tools {
    pub git: OsString,
    pub tree_sitter: OsString,
}

impl Default for Tools {
    fn default() -> Tools {
        Tools {
            git: "git".into(),
            tree_sitter: "tree-sitter".into(),
        }
    }
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum InstallError {
    /// No source (user entry or `parsers.lua`) for a language.
    #[error("{0}")]
    Unknown(String),
    /// A required tool is missing: `"git not found"`.
    #[error("{0}")]
    Tool(String),
    #[error("{0}")]
    Failed(String),
}

pub struct Installer {
    pub site: PathBuf,
    pub cache: PathBuf,
    pub tools: Tools,
    pub user: BTreeMap<String, GrammarSpec>,
    pub nvim_ts_url: String,
    pub nvim_ts_rev: String,
    pub textobjects_url: String,
    pub textobjects_rev: String,
}

/// What `site/parser-info/<lang>.source` records: where the parser came from.
pub fn source_key(spec: Option<&GrammarSpec>, nvim_rev: &str, textobjects_rev: &str) -> String {
    match spec {
        Some(s) => format!("user:{}@{}", s.url, git_ref(s)),
        None => format!("nvim-treesitter@{nvim_rev}+textobjects@{textobjects_rev}"),
    }
}

/// Parses a hidden `--grammar-spec LANG=TOML` argument. The TOML is a
/// document with `[grammar.<lang>]`'s keys, as `toml::to_string` writes it.
pub fn parse_grammar_spec(arg: &str) -> Result<(String, GrammarSpec), String> {
    let (lang, text) = arg
        .split_once('=')
        .ok_or_else(|| format!("--grammar-spec {arg:?}: expected LANG=TOML"))?;
    let spec: GrammarSpec = toml::from_str(text).map_err(|e| {
        format!(
            "--grammar-spec {lang}: {}",
            crate::config::one_line(e.message())
        )
    })?;
    spec.validate(lang)?;
    Ok((lang.to_string(), spec))
}

fn git_ref(s: &GrammarSpec) -> &str {
    s.revision
        .as_deref()
        .or(s.branch.as_deref())
        .unwrap_or("HEAD")
}

fn failed(msg: impl Into<String>) -> InstallError {
    InstallError::Failed(msg.into())
}

fn io_failed(what: &str, path: &Path, e: io::Error) -> InstallError {
    failed(format!("{what} {}: {e}", path.display()))
}

impl Installer {
    /// Languages with an installed `site/parser/<lang>.so`, sorted.
    pub fn installed(&self) -> Vec<String> {
        let Ok(dir) = std::fs::read_dir(self.site.join("parser")) else {
            return Vec::new();
        };
        let mut langs: Vec<String> = dir
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let lang = name.strip_suffix(".so")?;
                valid_lang_name(lang).then(|| lang.to_string())
            })
            .collect();
        langs.sort();
        langs
    }

    /// Installs `langs` (and their `requires` / `; inherits:` targets).
    /// Keeps going after a language fails; a missing tool stops at once.
    /// Progress and tool output go to `out`.
    pub fn install(&self, langs: &[String], out: &mut dyn Write) -> Result<(), InstallError> {
        let abs = |p: &Path| std::path::absolute(p).map_err(|e| io_failed("path", p, e));
        let mut run = Run {
            inst: self,
            site: abs(&self.site)?,
            cache: abs(&self.cache)?,
            out,
            done: HashSet::new(),
            failed: HashMap::new(),
            visiting: HashSet::new(),
            nvim: None,
            textobjects: false,
        };
        // One install at a time per cache: the server's children and a
        // manual `neo --install-grammar` share the nvim-treesitter clone
        // and dependency query dirs. Held until this returns.
        let _lock = if langs.iter().any(|l| valid_lang_name(l)) {
            Some(lock_cache(&run.cache, run.out)?)
        } else {
            None
        };
        let mut errors = Vec::new();
        for lang in langs {
            match run.install_one(lang) {
                Ok(()) => {}
                Err(e @ InstallError::Tool(_)) => return Err(e),
                Err(e) => {
                    run.say(&format!("error: {lang}: {e}"));
                    errors.push((lang, e));
                }
            }
        }
        match errors.len() {
            0 => Ok(()),
            1 => Err(errors.remove(0).1),
            _ => {
                let msg = errors
                    .iter()
                    .map(|(l, e)| format!("{l}: {e}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                if errors
                    .iter()
                    .all(|(_, e)| matches!(e, InstallError::Unknown(_)))
                {
                    Err(InstallError::Unknown(msg))
                } else {
                    Err(failed(msg))
                }
            }
        }
    }
}

/// Takes an exclusive `flock` on `<cache>/install.lock`, waiting (with a
/// note to `out`) while another install holds it.
fn lock_cache(cache: &Path, out: &mut dyn Write) -> Result<std::fs::File, InstallError> {
    use rustix::fs::{FlockOperation, flock};
    std::fs::create_dir_all(cache).map_err(|e| io_failed("create", cache, e))?;
    let path = cache.join("install.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| io_failed("open", &path, e))?;
    let lock_err = |e: rustix::io::Errno| io_failed("lock", &path, e.into());
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(e) if e == rustix::io::Errno::WOULDBLOCK => {
            let _ = writeln!(out, "waiting for another grammar install to finish");
            flock(&file, FlockOperation::LockExclusive).map_err(lock_err)?;
        }
        Err(e) => return Err(lock_err(e)),
    }
    Ok(file)
}

enum Source {
    Parser {
        spec: GrammarSpec,
        user: bool,
    },
    /// A `parsers.lua` entry without `install_info` (e.g. `ecma`).
    QueriesOnly {
        requires: Vec<String>,
    },
}

/// The evaluated `parsers.lua` table, plus the state that owns it.
struct NvimTs {
    _lua: Lua,
    parsers: Table,
}

struct Run<'a> {
    inst: &'a Installer,
    site: PathBuf,
    cache: PathBuf,
    out: &'a mut dyn Write,
    done: HashSet<String>,
    failed: HashMap<String, InstallError>,
    visiting: HashSet<String>,
    nvim: Option<NvimTs>,
    /// The textobjects checkout is at the pinned commit (this run).
    textobjects: bool,
}

impl Run<'_> {
    fn say(&mut self, msg: &str) {
        let _ = writeln!(self.out, "{msg}");
    }

    /// Installs `lang` once per run. Every name passes `valid_lang_name`
    /// here, before it becomes part of any path.
    fn install_one(&mut self, lang: &str) -> Result<(), InstallError> {
        if !valid_lang_name(lang) {
            return Err(failed(format!("invalid language name {lang:?}")));
        }
        if self.done.contains(lang) {
            return Ok(());
        }
        if let Some(e) = self.failed.get(lang) {
            return Err(e.clone());
        }
        if !self.visiting.insert(lang.to_string()) {
            return Ok(()); // a dependency cycle: already being installed
        }
        let r = self.install_source(lang);
        self.visiting.remove(lang);
        match &r {
            Ok(()) => {
                self.done.insert(lang.to_string());
            }
            Err(e) => {
                self.failed.insert(lang.to_string(), e.clone());
            }
        }
        r
    }

    /// Installs `dep` for `lang`. Its failure is `lang`'s failure, so an
    /// unknown dependency doesn't make `lang` itself look unknown.
    fn install_dep(&mut self, dep: &str, lang: &str) -> Result<(), InstallError> {
        self.install_one(dep).map_err(|e| match e {
            InstallError::Tool(_) => e,
            _ => failed(format!("{dep} (required by {lang}): {e}")),
        })
    }

    fn install_source(&mut self, lang: &str) -> Result<(), InstallError> {
        match self.source(lang)? {
            Source::QueriesOnly { requires } => {
                for r in &requires {
                    self.install_dep(r, lang)?;
                }
                let queries = self.nvim_queries(lang);
                let files = self.query_files(lang, queries.as_deref())?;
                self.install_inherits(lang, &files)?;
                self.copy_queries(lang, &files)?;
                self.say(&format!("installed {lang} (queries only)"));
                Ok(())
            }
            Source::Parser { spec, user } => self.install_parser(lang, &spec, user),
        }
    }

    fn install_parser(
        &mut self,
        lang: &str,
        spec: &GrammarSpec,
        user: bool,
    ) -> Result<(), InstallError> {
        for r in &spec.requires {
            self.install_dep(r, lang)?;
        }
        let repo = self.cache.join("grammars").join(lang);
        self.say(&format!("fetching {lang} from {}", spec.url));
        self.fetch(&repo, &spec.url, git_ref(spec))?;
        let rev = self.git_rev(&repo)?;

        let queries = if user {
            match &spec.queries {
                Some(q) => Some(inside(&repo, q, "queries")?),
                None => None,
            }
        } else {
            self.nvim_queries(lang)
        };
        let files = self.query_files(lang, queries.as_deref())?;
        self.install_inherits(lang, &files)?;

        let dir = match &spec.location {
            Some(l) => inside(&repo, l, "location")?,
            None => repo.clone(),
        };
        self.build(lang, spec, &dir)?;
        self.copy_queries(lang, &files)?;

        let info = self.site.join("parser-info");
        std::fs::create_dir_all(&info).map_err(|e| io_failed("create", &info, e))?;
        let key = source_key(
            user.then_some(spec),
            &self.inst.nvim_ts_rev,
            &self.inst.textobjects_rev,
        );
        for (ext, text) in [("revision", rev.as_str()), ("source", key.as_str())] {
            let p = info.join(format!("{lang}.{ext}"));
            std::fs::write(&p, text).map_err(|e| io_failed("write", &p, e))?;
        }
        let short: String = rev.chars().take(7).collect();
        self.say(&format!("installed {lang} ({short})"));
        Ok(())
    }

    /// Optional `tree-sitter generate`, then `tree-sitter build` into a
    /// per-process temp file renamed over `<lang>.so`, so a server with the
    /// old file mapped keeps its inode.
    fn build(&mut self, lang: &str, spec: &GrammarSpec, dir: &Path) -> Result<(), InstallError> {
        let ts = self.inst.tools.tree_sitter.clone();
        if spec.generate {
            let mut args: Vec<OsString> = vec![
                "generate".into(),
                "--abi".into(),
                tree_sitter::LANGUAGE_VERSION.to_string().into(),
            ];
            if spec.generate_from_json != Some(false) {
                args.push("src/grammar.json".into());
            }
            self.say(&format!("generating {lang}"));
            self.tool(&ts, &args, Some(dir), "tree-sitter generate")?;
        }
        let parsers = self.site.join("parser");
        std::fs::create_dir_all(&parsers).map_err(|e| io_failed("create", &parsers, e))?;
        let tmp = parsers.join(format!(".{lang}.so.{}.tmp", std::process::id()));
        let args: Vec<OsString> = vec!["build".into(), "-o".into(), tmp.clone().into()];
        self.say(&format!("building {lang}"));
        let built = self
            .tool(&ts, &args, Some(dir), "tree-sitter build")
            .and_then(|_| {
                if tmp.is_file() {
                    Ok(())
                } else {
                    Err(failed("tree-sitter build: no output file"))
                }
            })
            .and_then(|()| {
                let so = parsers.join(format!("{lang}.so"));
                std::fs::rename(&tmp, &so).map_err(|e| io_failed("rename to", &so, e))
            });
        if built.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        built
    }

    /// The query files to install for `lang`: `dir`'s `*.scm`, plus the
    /// textobjects checkout's `textobjects.scm` when `dir` has none. The
    /// checkout is fetched only when that is needed; a language it lacks
    /// just gets no `textobjects.scm`.
    fn query_files(
        &mut self,
        lang: &str,
        dir: Option<&Path>,
    ) -> Result<Vec<PathBuf>, InstallError> {
        let mut files = scm_files(dir);
        if !files
            .iter()
            .any(|f| f.file_name() == Some("textobjects.scm".as_ref()))
        {
            self.ensure_textobjects()?;
            let extra = self
                .cache
                .join("nvim-treesitter-textobjects/queries")
                .join(lang)
                .join("textobjects.scm");
            if extra.is_file() {
                files.push(extra);
            }
        }
        Ok(files)
    }

    /// Checks out nvim-treesitter-textobjects at the pinned commit
    /// (fetching only when HEAD differs), at most once per run.
    fn ensure_textobjects(&mut self) -> Result<(), InstallError> {
        if self.textobjects {
            return Ok(());
        }
        let dir = self.cache.join("nvim-treesitter-textobjects");
        let rev = self.inst.textobjects_rev.clone();
        let head = if dir.join(".git").exists() {
            self.git_rev(&dir).ok()
        } else {
            None
        };
        if head.as_deref() != Some(rev.as_str()) {
            let url = self.inst.textobjects_url.clone();
            self.say(&format!("fetching nvim-treesitter-textobjects {rev}"));
            self.fetch(&dir, &url, &rev)?;
        }
        self.textobjects = true;
        Ok(())
    }

    /// Installs the required `; inherits:` targets of every query file in
    /// `files`, before the language that inherits them.
    fn install_inherits(&mut self, lang: &str, files: &[PathBuf]) -> Result<(), InstallError> {
        let mut targets = Vec::new();
        for file in files {
            if let Ok(text) = std::fs::read_to_string(file) {
                targets.extend(required_inherits(&text));
            }
        }
        // A file that inherits its own language extends it (nvim).
        for t in targets.into_iter().filter(|t| t != lang) {
            self.install_dep(&t, lang)?;
        }
        Ok(())
    }

    /// Replaces `site/queries/<lang>/` wholesale with `files` (removes it
    /// when there are none).
    fn copy_queries(&mut self, lang: &str, files: &[PathBuf]) -> Result<(), InstallError> {
        let root = self.site.join("queries");
        let dest = root.join(lang);
        let pid = std::process::id();
        if files.is_empty() {
            return match std::fs::remove_dir_all(&dest) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(io_failed("remove", &dest, e)),
                _ => Ok(()),
            };
        }
        let tmp = root.join(format!(".{lang}.{pid}.tmp"));
        let old = root.join(format!(".{lang}.{pid}.old"));
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_dir_all(&old);
        std::fs::create_dir_all(&tmp).map_err(|e| io_failed("create", &tmp, e))?;
        for f in files {
            let to = tmp.join(f.file_name().unwrap_or_default());
            if let Err(e) = std::fs::copy(f, &to) {
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(io_failed("copy", f, e));
            }
        }
        let had_old = std::fs::rename(&dest, &old).is_ok();
        if let Err(e) = std::fs::rename(&tmp, &dest) {
            if had_old {
                let _ = std::fs::rename(&old, &dest);
            }
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(io_failed("rename to", &dest, e));
        }
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    }

    fn source(&mut self, lang: &str) -> Result<Source, InstallError> {
        if let Some(spec) = self.inst.user.get(lang) {
            spec.validate(lang).map_err(failed)?;
            return Ok(Source::Parser {
                spec: spec.clone(),
                user: true,
            });
        }
        self.ensure_nvim()?;
        let parsers = &self.nvim.as_ref().expect("ensure_nvim loaded it").parsers;
        nvim_entry(parsers, lang)
    }

    /// `runtime/queries/<lang>` in the checkout, if it exists.
    fn nvim_queries(&self, lang: &str) -> Option<PathBuf> {
        let dir = self
            .cache
            .join("nvim-treesitter/runtime/queries")
            .join(lang);
        dir.is_dir().then_some(dir)
    }

    /// Checks out nvim-treesitter at the pinned commit (fetching only when
    /// HEAD differs) and evaluates `parsers.lua` once per run.
    fn ensure_nvim(&mut self) -> Result<(), InstallError> {
        if self.nvim.is_some() {
            return Ok(());
        }
        let dir = self.cache.join("nvim-treesitter");
        let rev = self.inst.nvim_ts_rev.clone();
        let head = if dir.join(".git").exists() {
            self.git_rev(&dir).ok()
        } else {
            None
        };
        if head.as_deref() != Some(rev.as_str()) {
            let url = self.inst.nvim_ts_url.clone();
            self.say(&format!("fetching nvim-treesitter {rev}"));
            self.fetch(&dir, &url, &rev)?;
        }
        let file = dir.join("lua/nvim-treesitter/parsers.lua");
        let text = std::fs::read_to_string(&file).map_err(|e| io_failed("read", &file, e))?;
        let lua = Lua::new_with(StdLib::NONE, LuaOptions::default())
            .map_err(|e| failed(format!("parsers.lua: {e}")))?;
        let parsers: Table = lua
            .load(&text)
            .set_name("@parsers.lua")
            .eval()
            .map_err(|e| {
                failed(format!(
                    "parsers.lua: {}",
                    crate::config::one_line(&e.to_string())
                ))
            })?;
        self.nvim = Some(NvimTs { _lua: lua, parsers });
        Ok(())
    }

    /// `git init` (once), shallow-fetch `refname` from `url`, check it out.
    fn fetch(&mut self, dir: &Path, url: &str, refname: &str) -> Result<(), InstallError> {
        std::fs::create_dir_all(dir).map_err(|e| io_failed("create", dir, e))?;
        if !dir.join(".git").exists() {
            self.git(dir, &["init", "-q"], "git init")?;
        }
        self.git(
            dir,
            &["fetch", "--depth", "1", "--", url, refname],
            "git fetch",
        )?;
        self.git(
            dir,
            &[
                "-c",
                "advice.detachedHead=false",
                "checkout",
                "-q",
                "--force",
                "FETCH_HEAD",
            ],
            "git checkout",
        )?;
        Ok(())
    }

    fn git_rev(&mut self, dir: &Path) -> Result<String, InstallError> {
        let out = self.git(dir, &["rev-parse", "HEAD"], "git rev-parse")?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn git(&mut self, dir: &Path, args: &[&str], step: &str) -> Result<Output, InstallError> {
        let git = self.inst.tools.git.clone();
        let mut full: Vec<OsString> = vec!["-C".into(), dir.into()];
        full.extend(args.iter().map(OsString::from));
        self.tool(&git, &full, None, step)
    }

    /// Runs `tool` with `args` (no shell). Its stderr goes to `out`. A
    /// non-zero exit fails with `<step>: <last stderr line>`.
    fn tool(
        &mut self,
        tool: &OsStr,
        args: &[OsString],
        cwd: Option<&Path>,
        step: &str,
    ) -> Result<Output, InstallError> {
        let mut cmd = Command::new(tool);
        cmd.args(args)
            .stdin(Stdio::null())
            .env("GIT_TERMINAL_PROMPT", "0");
        if let Some(d) = cwd {
            cmd.current_dir(d);
        }
        let output = spawn_output(&mut cmd).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                InstallError::Tool(format!("{} not found", tool.to_string_lossy()))
            } else {
                failed(format!("{step}: {e}"))
            }
        })?;
        let _ = self.out.write_all(&output.stderr);
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let last = stderr
                .lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .map_or_else(|| output.status.to_string(), str::to_string);
            return Err(failed(format!("{step}: {last}")));
        }
        Ok(output)
    }
}

/// `Command::output`, retrying briefly on ETXTBSY (a just-written
/// executable still open for writing in a concurrently forked child).
fn spawn_output(cmd: &mut Command) -> io::Result<Output> {
    let mut tries = 0;
    loop {
        match cmd.output() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && tries < 5 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            r => return r,
        }
    }
}

/// Regular `*.scm` files directly in `dir` (symlinks skipped), sorted.
fn scm_files(dir: Option<&Path>) -> Vec<PathBuf> {
    let Some(rd) = dir.and_then(|d| std::fs::read_dir(d).ok()) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "scm"))
        .collect();
    files.sort();
    files
}

/// `base/rel`, only if `rel` is a plain relative path that resolves (after
/// symlinks) to an existing directory inside `base`.
fn inside(base: &Path, rel: &str, what: &str) -> Result<PathBuf, InstallError> {
    let plain = !rel.is_empty()
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    let bad = || {
        failed(format!(
            "{what} {rel:?} must be a directory inside the repo"
        ))
    };
    if !plain {
        return Err(bad());
    }
    let dir = base.join(rel);
    let (Ok(real), Ok(real_base)) = (dir.canonicalize(), base.canonicalize()) else {
        return Err(bad());
    };
    if !real.starts_with(&real_base) || !real.is_dir() {
        return Err(bad());
    }
    Ok(dir)
}

/// Converts `parsers.lua`'s entry for `lang`. Keys neo doesn't use
/// (`tier`, `maintainers`, `readme_note`, ...) are ignored.
fn nvim_entry(parsers: &Table, lang: &str) -> Result<Source, InstallError> {
    let bad = |e: mlua::Error| {
        failed(format!(
            "parsers.lua: {lang}: {}",
            crate::config::one_line(&e.to_string())
        ))
    };
    let entry = match parsers.get::<Value>(lang).map_err(bad)? {
        Value::Nil => {
            return Err(InstallError::Unknown(format!(
                "no grammar source for {lang}"
            )));
        }
        Value::Table(t) => t,
        _ => return Err(failed(format!("parsers.lua: {lang}: entry is not a table"))),
    };
    let requires: Vec<String> = entry
        .get::<Option<Vec<String>>>("requires")
        .map_err(bad)?
        .unwrap_or_default();
    let Some(info) = entry.get::<Option<Table>>("install_info").map_err(bad)? else {
        return Ok(Source::QueriesOnly { requires });
    };
    let spec = GrammarSpec {
        url: info.get("url").map_err(bad)?,
        revision: info.get("revision").map_err(bad)?,
        branch: info.get("branch").map_err(bad)?,
        location: info.get("location").map_err(bad)?,
        generate: info
            .get::<Option<bool>>("generate")
            .map_err(bad)?
            .unwrap_or(false),
        generate_from_json: info.get("generate_from_json").map_err(bad)?,
        requires,
        queries: None,
    };
    spec.validate(lang).map_err(failed)?;
    Ok(Source::Parser { spec, user: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;
    use std::process::Command;

    fn has_git() -> bool {
        let ok = Command::new("git").arg("--version").output().is_ok();
        if !ok {
            eprintln!("skipping: git not found");
        }
        ok
    }

    /// Runs git hermetically (no user/system config) for fixture repos.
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

    /// A committed repo holding `files`. Returns its HEAD commit.
    fn repo(dir: &Path, files: &[(&str, &str)]) -> String {
        std::fs::create_dir_all(dir).unwrap();
        for (path, text) in files {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        git(dir, &["init", "-q"]);
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", "init"]);
        git(dir, &["rev-parse", "HEAD"])
    }

    /// A fake `tree-sitter` that logs its args and writes the `-o` file.
    fn fake_tree_sitter(dir: &Path) -> (PathBuf, PathBuf) {
        let log = dir.join("ts.log");
        let script = dir.join("tree-sitter");
        let text = format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = -o ]; then shift; printf so > \"$1\"; fi\n  shift\ndone\n",
            log.display()
        );
        std::fs::write(&script, text).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (script, log)
    }

    struct Env {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        log: PathBuf,
        inst: Installer,
    }

    fn env() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let (ts, log) = fake_tree_sitter(&root);
        let inst = Installer {
            site: root.join("site"),
            cache: root.join("cache"),
            tools: Tools {
                git: "git".into(),
                tree_sitter: ts.into(),
            },
            user: BTreeMap::new(),
            nvim_ts_url: root.join("no-nvim-ts").display().to_string(),
            nvim_ts_rev: NVIM_TREESITTER_REV.into(),
            textobjects_url: root.join("no-textobjects").display().to_string(),
            textobjects_rev: NVIM_TS_TEXTOBJECTS_REV.into(),
        };
        let mut e = Env {
            _tmp: tmp,
            root,
            log,
            inst,
        };
        if has_git() {
            fake_textobjects(&mut e, &[("none/textobjects.scm", "")]);
        }
        e
    }

    /// A fake nvim-treesitter-textobjects checkout holding `queries/<path>`.
    fn fake_textobjects(e: &mut Env, queries: &[(&str, &str)]) {
        let dir = e.root.join("textobjects");
        let _ = std::fs::remove_dir_all(&dir);
        let paths: Vec<String> = queries
            .iter()
            .map(|(p, _)| format!("queries/{p}"))
            .collect();
        let files: Vec<(&str, &str)> = paths
            .iter()
            .zip(queries)
            .map(|(p, (_, t))| (p.as_str(), *t))
            .collect();
        let rev = repo(&dir, &files);
        e.inst.textobjects_url = dir.display().to_string();
        e.inst.textobjects_rev = rev;
    }

    /// A `git` wrapper that logs its arguments, then runs the real one.
    fn logging_git(e: &mut Env) -> PathBuf {
        let log = e.root.join("git.log");
        let script = e.root.join("git-logged");
        let text = format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        );
        std::fs::write(&script, text).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        e.inst.tools.git = script.into();
        log
    }

    fn spec(url: &str) -> GrammarSpec {
        GrammarSpec {
            url: url.into(),
            revision: None,
            branch: None,
            location: None,
            generate: false,
            generate_from_json: None,
            requires: vec![],
            queries: None,
        }
    }

    /// A fake nvim-treesitter checkout whose `parsers.lua` is `lua`.
    fn fake_nvim_ts(e: &mut Env, lua: &str, queries: &[(&str, &str)]) {
        let dir = e.root.join("nvim-ts");
        let mut files = vec![("lua/nvim-treesitter/parsers.lua", lua)];
        let paths: Vec<String> = queries
            .iter()
            .map(|(p, _)| format!("runtime/queries/{p}"))
            .collect();
        for (p, (_, text)) in paths.iter().zip(queries) {
            files.push((p, text));
        }
        let rev = repo(&dir, &files);
        e.inst.nvim_ts_url = dir.display().to_string();
        e.inst.nvim_ts_rev = rev;
    }

    fn langs(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    fn run(e: &Env, l: &[&str]) -> (Result<(), InstallError>, String) {
        let mut out = Vec::new();
        let r = e.inst.install(&langs(l), &mut out);
        (r, String::from_utf8_lossy(&out).into_owned())
    }

    fn read(p: impl AsRef<Path>) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    fn user_grammar(e: &mut Env) -> String {
        let g = e.root.join("gx");
        repo(
            &g,
            &[
                ("grammar.js", "module.exports = grammar({});"),
                ("queries/highlights.scm", "(x) @x\n"),
            ],
        );
        let url = g.display().to_string();
        let mut s = spec(&url);
        s.queries = Some("queries".into());
        e.inst.user.insert("x".into(), s);
        url
    }

    #[test]
    fn grammar_spec_arg() {
        let (lang, s) = parse_grammar_spec("xonsh=url = \"u\"\nrevision = \"r\"\n").unwrap();
        assert_eq!(lang, "xonsh");
        assert_eq!(s.url, "u");
        assert_eq!(s.revision.as_deref(), Some("r"));
        let mut round = spec("u2");
        round.requires = vec!["c".into()];
        let arg = format!("y={}", toml::to_string(&round).unwrap());
        assert_eq!(parse_grammar_spec(&arg).unwrap(), ("y".into(), round));
        assert!(parse_grammar_spec("nolang").is_err());
        assert!(parse_grammar_spec("../x=url = \"u\"").is_err());
        assert!(parse_grammar_spec("x=bogus = 1").is_err());
    }

    #[test]
    fn source_keys() {
        let mut s = spec("u");
        assert_eq!(source_key(Some(&s), "r", "t"), "user:u@HEAD");
        s.branch = Some("dev".into());
        assert_eq!(source_key(Some(&s), "r", "t"), "user:u@dev");
        s.revision = Some("abc".into());
        assert_eq!(source_key(Some(&s), "r", "t"), "user:u@abc");
        assert_eq!(
            source_key(None, "r", "t"),
            "nvim-treesitter@r+textobjects@t"
        );
    }

    #[test]
    fn source_key_records_both_pins() {
        assert_eq!(
            source_key(None, "aaa", "bbb"),
            "nvim-treesitter@aaa+textobjects@bbb"
        );
    }

    fn python_lua(e: &Env, gp: &str, extra: &str) -> String {
        format!(
            "return {{\n  python = {{ install_info = {{ url = '{}', revision = '{gp}' }} }},\n  ecma = {{ readme_note = 'q' }},\n{extra}}}\n",
            e.root.join("gp").display()
        )
    }

    #[test]
    fn installs_textobjects_query() {
        if !has_git() {
            return;
        }
        let mut e = env();
        let gp = repo(&e.root.join("gp"), &[("grammar.js", "p")]);
        let lua = python_lua(&e, &gp, "");
        fake_nvim_ts(&mut e, &lua, &[("python/highlights.scm", "(p) @p\n")]);
        fake_textobjects(
            &mut e,
            &[("python/textobjects.scm", "(x) @function.outer\n")],
        );
        let (r, out) = run(&e, &["python"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let q = e.inst.site.join("queries/python");
        assert_eq!(read(q.join("highlights.scm")), "(p) @p\n");
        assert_eq!(read(q.join("textobjects.scm")), "(x) @function.outer\n");
        assert_eq!(
            read(e.inst.site.join("parser-info/python.source")),
            format!(
                "nvim-treesitter@{}+textobjects@{}",
                e.inst.nvim_ts_rev, e.inst.textobjects_rev
            )
        );
    }

    #[test]
    fn textobjects_inherits_installs_dep() {
        if !has_git() {
            return;
        }
        let mut e = env();
        let gp = repo(&e.root.join("gp"), &[("grammar.js", "p")]);
        let lua = python_lua(&e, &gp, "");
        fake_nvim_ts(
            &mut e,
            &lua,
            &[
                ("python/highlights.scm", "(p) @p\n"),
                ("ecma/highlights.scm", "(e) @e\n"),
            ],
        );
        fake_textobjects(
            &mut e,
            &[(
                "python/textobjects.scm",
                "; inherits: ecma\n(x) @function.outer",
            )],
        );
        let (r, out) = run(&e, &["python"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        assert_eq!(
            read(e.inst.site.join("queries/ecma/highlights.scm")),
            "(e) @e\n"
        );
        let (ei, pi) = (
            out.find("installed ecma").unwrap(),
            out.find("installed python").unwrap(),
        );
        assert!(ei < pi, "{out}");
    }

    #[test]
    fn user_textobjects_wins() {
        if !has_git() {
            return;
        }
        let mut e = env();
        let g = e.root.join("gx");
        repo(
            &g,
            &[
                ("grammar.js", "module.exports = grammar({});"),
                ("queries/highlights.scm", "(x) @x\n"),
                ("queries/textobjects.scm", "(mine) @function.outer\n"),
            ],
        );
        let mut s = spec(&g.display().to_string());
        s.queries = Some("queries".into());
        e.inst.user.insert("x".into(), s);
        fake_textobjects(
            &mut e,
            &[("x/textobjects.scm", "(theirs) @function.outer\n")],
        );
        let log = logging_git(&mut e);
        let (r, out) = run(&e, &["x"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        assert_eq!(
            read(e.inst.site.join("queries/x/textobjects.scm")),
            "(mine) @function.outer\n"
        );
        let url = e.inst.textobjects_url.clone();
        assert!(!read(log).contains(&url), "textobjects fetched needlessly");
    }

    #[test]
    fn textobjects_fetched_once_per_run() {
        if !has_git() {
            return;
        }
        let mut e = env();
        let gp = repo(&e.root.join("gp"), &[("grammar.js", "p")]);
        let lua = python_lua(
            &e,
            &gp,
            &format!(
                "  rust = {{ install_info = {{ url = '{}', revision = '{gp}' }} }},\n",
                e.root.join("gp").display()
            ),
        );
        fake_nvim_ts(
            &mut e,
            &lua,
            &[
                ("python/highlights.scm", "(p) @p\n"),
                ("rust/highlights.scm", "(r) @r\n"),
            ],
        );
        fake_textobjects(
            &mut e,
            &[
                ("python/textobjects.scm", "(a) @a\n"),
                ("rust/textobjects.scm", "(b) @b\n"),
            ],
        );
        let log = logging_git(&mut e);
        let (r, out) = run(&e, &["python", "rust"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let url = e.inst.textobjects_url.clone();
        let fetches = read(&log)
            .lines()
            .filter(|l| l.contains(" fetch ") && l.contains(&url))
            .count();
        assert_eq!(fetches, 1);
        // A second run finds HEAD at the pin and fetches nothing more.
        let (r, out) = run(&e, &["python"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let fetches = read(&log)
            .lines()
            .filter(|l| l.contains(" fetch ") && l.contains(&url))
            .count();
        assert_eq!(fetches, 1);
    }

    #[test]
    fn textobjects_fetch_failure_is_an_error() {
        if !has_git() {
            return;
        }
        let mut e = env();
        user_grammar(&mut e);
        e.inst.textobjects_url = e.root.join("missing-textobjects").display().to_string();
        e.inst.textobjects_rev = "0".repeat(40);
        let (r, _) = run(&e, &["x"]);
        match r {
            Err(InstallError::Failed(m)) => assert!(m.starts_with("git fetch: "), "{m}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn installs_user_grammar_from_git() {
        if !has_git() {
            return;
        }
        let mut e = env();
        let url = user_grammar(&mut e);
        let (r, out) = run(&e, &["x"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let site = &e.inst.site;
        assert!(site.join("parser/x.so").is_file());
        assert_eq!(read(site.join("queries/x/highlights.scm")), "(x) @x\n");
        assert_eq!(
            read(site.join("parser-info/x.source")),
            format!("user:{url}@HEAD")
        );
        let head = git(&e.root.join("gx"), &["rev-parse", "HEAD"]);
        assert_eq!(read(site.join("parser-info/x.revision")), head);
        assert!(
            out.contains(&format!("installed x ({})", &head[..7])),
            "{out}"
        );
        assert_eq!(e.inst.installed(), vec!["x".to_string()]);
    }

    #[test]
    fn installs_nvim_treesitter_language() {
        if !has_git() {
            return;
        }
        let mut e = env();
        let gy = repo(&e.root.join("gy"), &[("grammar.js", "y")]);
        let gz = repo(&e.root.join("gz"), &[("grammar.js", "z")]);
        let lua = format!(
            "return {{\n  y = {{ install_info = {{ url = '{}', revision = '{gy}' }}, requires = {{ 'z' }}, tier = 2 }},\n  z = {{ install_info = {{ url = '{}', revision = '{gz}' }}, maintainers = {{ '@a' }} }},\n}}\n",
            e.root.join("gy").display(),
            e.root.join("gz").display()
        );
        fake_nvim_ts(
            &mut e,
            &lua,
            &[
                ("y/highlights.scm", "(y) @y\n"),
                ("z/highlights.scm", "(z) @z\n"),
            ],
        );
        let (r, out) = run(&e, &["y"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let site = &e.inst.site;
        assert!(site.join("parser/y.so").is_file());
        assert!(site.join("parser/z.so").is_file());
        assert_eq!(read(site.join("queries/y/highlights.scm")), "(y) @y\n");
        assert_eq!(read(site.join("queries/z/highlights.scm")), "(z) @z\n");
        assert_eq!(read(site.join("parser-info/y.revision")), gy);
        assert_eq!(
            read(site.join("parser-info/y.source")),
            format!(
                "nvim-treesitter@{}+textobjects@{}",
                e.inst.nvim_ts_rev, e.inst.textobjects_rev
            )
        );
        // Requirements install first.
        let (zi, yi) = (
            out.find("installed z").unwrap(),
            out.find("installed y").unwrap(),
        );
        assert!(zi < yi, "{out}");
        assert_eq!(e.inst.installed(), langs(&["y", "z"]));
    }

    #[test]
    fn inherits_installs_query_only_language() {
        if !has_git() {
            return;
        }
        let mut e = env();
        let gy = repo(&e.root.join("gy"), &[("grammar.js", "y")]);
        let lua = format!(
            "return {{\n  y = {{ install_info = {{ url = '{}', revision = '{gy}' }} }},\n  base = {{ readme_note = 'queries only' }},\n  opt = {{ readme_note = 'queries only' }},\n}}\n",
            e.root.join("gy").display()
        );
        fake_nvim_ts(
            &mut e,
            &lua,
            &[
                ("y/highlights.scm", "; inherits: base,(opt)\n(y) @y\n"),
                ("base/highlights.scm", "(b) @b\n"),
                ("opt/highlights.scm", "(o) @o\n"),
            ],
        );
        let (r, out) = run(&e, &["y"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let site = &e.inst.site;
        assert_eq!(read(site.join("queries/base/highlights.scm")), "(b) @b\n");
        assert!(!site.join("parser/base.so").exists());
        // Parenthesized (optional) inherits are not installed.
        assert!(!site.join("queries/opt").exists());
    }

    #[test]
    fn generate_flag_runs_generate() {
        if !has_git() {
            return;
        }
        let mut e = env();
        user_grammar(&mut e);
        e.inst.user.get_mut("x").unwrap().generate = true;
        let (r, out) = run(&e, &["x"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let log = read(&e.log);
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert_eq!(
            lines[0],
            format!(
                "generate --abi {} src/grammar.json",
                tree_sitter::LANGUAGE_VERSION
            )
        );
        assert!(lines[1].starts_with("build -o "), "{log}");
    }

    #[test]
    fn generate_from_js_omits_grammar_json() {
        if !has_git() {
            return;
        }
        let mut e = env();
        user_grammar(&mut e);
        let s = e.inst.user.get_mut("x").unwrap();
        s.generate = true;
        s.generate_from_json = Some(false);
        let (r, out) = run(&e, &["x"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let log = read(&e.log);
        assert_eq!(
            log.lines().next().unwrap(),
            format!("generate --abi {}", tree_sitter::LANGUAGE_VERSION)
        );
    }

    #[test]
    fn unknown_language() {
        if !has_git() {
            return;
        }
        let mut e = env();
        fake_nvim_ts(&mut e, "return {}", &[]);
        let (r, _) = run(&e, &["nope"]);
        assert!(matches!(r, Err(InstallError::Unknown(_))), "{r:?}");
    }

    #[test]
    fn unknown_dependency_is_a_failure_not_unknown() {
        if !has_git() {
            return;
        }
        let mut e = env();
        let gy = repo(&e.root.join("gy"), &[("grammar.js", "y")]);
        let lua = format!(
            "return {{ y = {{ install_info = {{ url = '{}', revision = '{gy}' }}, requires = {{ 'w' }} }} }}",
            e.root.join("gy").display()
        );
        fake_nvim_ts(&mut e, &lua, &[]);
        let (r, _) = run(&e, &["y"]);
        assert_eq!(
            r,
            Err(InstallError::Failed(
                "w (required by y): no grammar source for w".into()
            ))
        );
    }

    /// A `Write` that forwards each write over a channel, so a test can
    /// see output while `install` is still running on another thread.
    struct ChanOut(std::sync::mpsc::Sender<String>);

    impl Write for ChanOut {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let _ = self.0.send(String::from_utf8_lossy(buf).into_owned());
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn install_waits_for_the_cache_lock() {
        use rustix::fs::{FlockOperation, flock};
        use std::time::Duration;
        let mut e = env();
        e.inst.tools.git = e.root.join("no-git").into(); // fail fast once locked
        std::fs::create_dir_all(&e.inst.cache).unwrap();
        let held = std::fs::File::create(e.inst.cache.join("install.lock")).unwrap();
        flock(&held, FlockOperation::LockExclusive).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let inst = e.inst;
        let t = std::thread::spawn(move || {
            let r = inst.install(&langs(&["x"]), &mut ChanOut(tx));
            let _ = done_tx.send(());
            (r, inst)
        });
        let first = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            first.contains("waiting for another grammar install"),
            "{first}"
        );
        assert!(done_rx.recv_timeout(Duration::from_millis(200)).is_err());
        drop(held);
        done_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let (r, _inst) = t.join().unwrap();
        assert!(r.is_err(), "{r:?}");
    }

    #[test]
    fn invalid_language_name_is_rejected() {
        let e = env();
        let (r, _) = run(&e, &["../evil"]);
        assert!(matches!(r, Err(InstallError::Failed(_))), "{r:?}");
        assert!(!e.inst.cache.exists());
    }

    #[test]
    fn invalid_name_from_parsers_lua_is_rejected() {
        if !has_git() {
            return;
        }
        let mut e = env();
        let gy = repo(&e.root.join("gy"), &[("grammar.js", "y")]);
        let lua = format!(
            "return {{ y = {{ install_info = {{ url = '{}', revision = '{gy}' }}, requires = {{ '../z' }} }} }}",
            e.root.join("gy").display()
        );
        fake_nvim_ts(&mut e, &lua, &[]);
        let (r, _) = run(&e, &["y"]);
        assert!(matches!(r, Err(InstallError::Failed(_))), "{r:?}");
        assert!(!e.inst.site.join("parser/y.so").exists());
    }

    #[test]
    fn location_must_stay_inside_repo() {
        if !has_git() {
            return;
        }
        let mut e = env();
        user_grammar(&mut e);
        e.inst.user.get_mut("x").unwrap().location = Some("../..".into());
        let (r, _) = run(&e, &["x"]);
        assert!(matches!(r, Err(InstallError::Failed(_))), "{r:?}");
    }

    #[test]
    fn missing_tool() {
        if !has_git() {
            return;
        }
        let mut e = env();
        user_grammar(&mut e);
        e.inst.tools.tree_sitter = "/nonexistent".into();
        let (r, _) = run(&e, &["x"]);
        assert_eq!(r, Err(InstallError::Tool("/nonexistent not found".into())));
    }

    #[test]
    fn failing_step_reports_last_stderr_line() {
        if !has_git() {
            return;
        }
        let mut e = env();
        e.inst.user.insert(
            "x".into(),
            spec(&e.root.join("missing").display().to_string()),
        );
        let (r, out) = run(&e, &["x"]);
        match r {
            Err(InstallError::Failed(m)) => {
                assert!(m.starts_with("git fetch: "), "{m}");
                assert!(!m.contains('\n'));
            }
            other => panic!("{other:?}"),
        }
        assert!(!out.is_empty());
    }

    #[test]
    fn replace_is_atomic_rename() {
        if !has_git() {
            return;
        }
        let mut e = env();
        user_grammar(&mut e);
        let so = e.inst.site.join("parser/x.so");
        let (r, out) = run(&e, &["x"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let ino1 = std::fs::metadata(&so).unwrap().ino();
        // Hold the old inode alive, as a running server's mapping would.
        let _keep = std::fs::File::open(&so).unwrap();
        let (r, out) = run(&e, &["x"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        let ino2 = std::fs::metadata(&so).unwrap().ino();
        assert_ne!(ino1, ino2);
        let leftovers: Vec<_> = std::fs::read_dir(e.inst.site.join("parser"))
            .unwrap()
            .map(|d| d.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp") || n.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn queries_replaced_wholesale() {
        if !has_git() {
            return;
        }
        let mut e = env();
        user_grammar(&mut e);
        let stale = e.inst.site.join("queries/x/stale.scm");
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(&stale, "old").unwrap();
        let (r, out) = run(&e, &["x"]);
        r.unwrap_or_else(|err| panic!("{err}\n{out}"));
        assert!(!stale.exists());
        assert!(e.inst.site.join("queries/x/highlights.scm").exists());
    }
}
