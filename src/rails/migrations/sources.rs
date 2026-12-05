//! Project files that a migration refers to: modules its class includes and scripts it
//! loads. A file is found from a literal `require` / `require_relative` / `load` path or
//! from the Rails autoload layout, is read only when a migration names it, and is parsed
//! once.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use ruby_prism::{CallNode, Node, ParseResult, StatementsNode, Visit};

use super::{DefEntry, FileRef, collect_def, embedded_single, node_name};

pub(super) struct SourceFile {
    path: PathBuf,
    bytes: Vec<u8>,
}

#[derive(Clone, Copy)]
enum FileStatus {
    Missing,
    Unread,
    Loaded(usize),
}

/// Which project files exist and which are read. Results of `stat` are cached per path.
pub(super) struct FileLookup {
    root: PathBuf,
    status: HashMap<PathBuf, FileStatus>,
    autoload_dirs: Option<Vec<PathBuf>>,
}

impl FileLookup {
    pub(super) fn new(root: &Path) -> Self {
        FileLookup {
            root: root.to_path_buf(),
            status: HashMap::new(),
            autoload_dirs: None,
        }
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    fn status(&mut self, path: &Path) -> FileStatus {
        if let Some(status) = self.status.get(path) {
            return *status;
        }
        let status = if path.is_file() {
            FileStatus::Unread
        } else {
            FileStatus::Missing
        };
        self.status.insert(path.to_path_buf(), status);
        status
    }

    pub(super) fn loaded(&self, path: &Path) -> Option<usize> {
        match self.status.get(path) {
            Some(FileStatus::Loaded(index)) => Some(*index),
            _ => None,
        }
    }

    /// Reads the files a migration asked for. The new files get the indexes from
    /// `first_index` on.
    pub(super) fn read(&mut self, paths: Vec<PathBuf>, first_index: usize) -> Vec<SourceFile> {
        let mut sources = Vec::new();
        for path in paths {
            if !matches!(self.status.get(&path), Some(FileStatus::Unread)) {
                continue;
            }
            let status = match std::fs::read(&path) {
                Ok(bytes) => {
                    sources.push(SourceFile {
                        path: path.clone(),
                        bytes,
                    });
                    FileStatus::Loaded(first_index + sources.len() - 1)
                }
                Err(_) => FileStatus::Missing,
            };
            self.status.insert(path, status);
        }
        sources
    }

    /// Rails autoload roots: `lib/`, every `app/*/`, and every `app/*/concerns/`.
    fn autoload_dirs(&mut self) -> Vec<PathBuf> {
        if let Some(dirs) = &self.autoload_dirs {
            return dirs.clone();
        }
        let mut dirs = vec![self.root.join("lib")];
        let mut app_dirs: Vec<PathBuf> = std::fs::read_dir(self.root.join("app"))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_dir())
                    .collect()
            })
            .unwrap_or_default();
        app_dirs.sort();
        for dir in app_dirs {
            let concerns = dir.join("concerns");
            dirs.push(dir);
            if concerns.is_dir() {
                dirs.push(concerns);
            }
        }
        self.autoload_dirs = Some(dirs.clone());
        dirs
    }
}

pub(super) fn parse_sources(sources: &[SourceFile]) -> Vec<ParseResult<'_>> {
    sources
        .iter()
        .map(|source| ruby_prism::parse(&source.bytes))
        .collect()
}

/// `include` / `prepend` of a constant. `candidates` lists the full names the constant may
/// mean, innermost lexical scope first; it is empty when the argument is not a constant.
pub(super) struct Include {
    prepend: bool,
    candidates: Vec<String>,
}

pub(super) struct ModuleDef<'p> {
    file: FileRef,
    /// Instance methods in source order.
    pub(super) defs: Vec<DefEntry<'p>>,
    includes: Vec<Include>,
    /// The body defines methods in ways we do not read (`included do`, `define_method`, ...).
    opaque: bool,
}

pub(super) struct FileInfo<'p> {
    pub(super) path: &'p Path,
    pub(super) program: Option<StatementsNode<'p>>,
    requires: Vec<PathBuf>,
    loads: Vec<PathBuf>,
    modules: HashMap<String, ModuleDef<'p>>,
}

impl<'p> FileInfo<'p> {
    pub(super) fn analyze(
        path: &'p Path,
        file: FileRef,
        program: Option<StatementsNode<'p>>,
        root: &Path,
    ) -> Self {
        let mut info = FileInfo {
            path,
            program: None,
            requires: Vec::new(),
            loads: Vec::new(),
            modules: HashMap::new(),
        };
        let Some(program) = program else {
            return info;
        };
        for node in program.body().iter() {
            if let Some(call) = node.as_call_node()
                && call.receiver().is_none()
            {
                let kind = match call.name().as_slice() {
                    b"require" => Some(LoadKind::Require),
                    b"require_relative" => Some(LoadKind::RequireRelative),
                    b"load" => Some(LoadKind::Load),
                    _ => None,
                };
                if let Some(kind) = kind
                    && let Some(path) = loaded_path(&call, kind, path, root)
                {
                    info.requires.push(path);
                }
            }
        }
        let text = program.location().as_slice();
        if text.windows(4).any(|window| window == b"load") {
            let mut loads = LoadScan {
                file: path,
                root,
                found: Vec::new(),
            };
            loads.visit(&program.as_node());
            info.loads = loads.found;
        }
        collect_modules(&program, None, &mut Vec::new(), file, &mut info.modules);
        info.program = Some(program);
        info
    }
}

/// The analyzed files that are read so far, by index.
pub(super) struct Library<'p> {
    files: Vec<&'p FileInfo<'p>>,
}

impl<'p> Library<'p> {
    pub(super) fn empty() -> Self {
        Library { files: Vec::new() }
    }

    pub(super) fn len(&self) -> usize {
        self.files.len()
    }

    /// This library with `more` files after its own.
    pub(super) fn extend(&self, more: &'p [FileInfo<'p>]) -> Self {
        let mut files = self.files.clone();
        files.extend(more);
        Library { files }
    }

    pub(super) fn file(&self, index: usize) -> &FileInfo<'p> {
        self.files[index]
    }
}

/// Analyzes newly parsed files, whose indexes start at `first_index`.
pub(super) fn analyze_sources<'p>(
    sources: &'p [SourceFile],
    parsed: &'p [ParseResult<'_>],
    first_index: usize,
    root: &Path,
) -> Vec<FileInfo<'p>> {
    sources
        .iter()
        .zip(parsed)
        .enumerate()
        .map(|(offset, (source, result))| {
            let program = if result.errors().next().is_some() {
                None
            } else {
                result
                    .node()
                    .as_program_node()
                    .map(|program| program.statements())
            };
            let file = FileRef::Library(first_index + offset);
            FileInfo::analyze(&source.path, file, program, root)
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum LoadKind {
    Require,
    RequireRelative,
    Load,
}

/// The file a `require` / `require_relative` / `load` call reads, when its path is a
/// literal. `require` and `require_relative` add `.rb`; a bare `require` name is looked up
/// in `lib/`, the load path Rails sets up.
pub(super) fn loaded_path(
    call: &CallNode<'_>,
    kind: LoadKind,
    file: &Path,
    root: &Path,
) -> Option<PathBuf> {
    let arguments = call.arguments()?;
    let mut arguments = arguments.arguments().iter();
    let first = arguments.next()?;
    let extra = arguments.next();
    if call.block().is_some()
        || (kind != LoadKind::Load && extra.is_some())
        || arguments.next().is_some()
    {
        return None;
    }
    let value = path_value(&first, file, root)?;
    let mut path = if value.is_absolute() {
        value
    } else {
        match kind {
            LoadKind::RequireRelative => file.parent()?.join(value),
            LoadKind::Load => root.join(value),
            LoadKind::Require => match value.components().next() {
                Some(Component::CurDir | Component::ParentDir) => root.join(value),
                _ => root.join("lib").join(value),
            },
        }
    };
    if kind != LoadKind::Load && path.extension().is_none_or(|extension| extension != "rb") {
        let mut name = path.file_name()?.to_os_string();
        name.push(".rb");
        path.set_file_name(name);
    }
    Some(normalize(&path))
}

/// Evaluates path expressions built from literals, `Rails.root`, `__dir__`, `__FILE__`,
/// `Pathname#join`, `File.join`, `File.expand_path`, and `File.dirname`.
fn path_value(node: &Node<'_>, file: &Path, root: &Path) -> Option<PathBuf> {
    if let Some(string) = node.as_string_node() {
        return Some(PathBuf::from(std::str::from_utf8(string.unescaped()).ok()?));
    }
    if node.as_source_file_node().is_some() {
        return Some(file.to_path_buf());
    }
    if let Some(interpolated) = node.as_interpolated_string_node() {
        let mut text = String::new();
        for part in interpolated.parts().iter() {
            if let Some(string) = part.as_string_node() {
                text.push_str(std::str::from_utf8(string.unescaped()).ok()?);
            } else {
                let inner = embedded_single(&part)?;
                text.push_str(path_value(&inner, file, root)?.to_str()?);
            }
        }
        return Some(PathBuf::from(text));
    }
    let call = node.as_call_node()?;
    if call.block().is_some() {
        return None;
    }
    let arguments: Vec<Node<'_>> = call
        .arguments()
        .map(|arguments| arguments.arguments().iter().collect())
        .unwrap_or_default();
    let name = call.name();
    let Some(receiver) = call.receiver() else {
        return match (name.as_slice(), arguments.as_slice()) {
            (b"__dir__", []) => file.parent().map(Path::to_path_buf),
            _ => None,
        };
    };
    match (name.as_slice(), arguments.as_slice()) {
        (b"root", []) if is_constant(&receiver, "Rails") => Some(root.to_path_buf()),
        (b"to_s" | b"to_path", []) => path_value(&receiver, file, root),
        (b"join", parts) if !is_constant(&receiver, "File") => {
            let mut path = path_value(&receiver, file, root)?;
            for part in parts {
                path = path.join(path_value(part, file, root)?);
            }
            Some(path)
        }
        (b"join", [first, rest @ ..]) if is_constant(&receiver, "File") => {
            let mut text = path_value(first, file, root)?.to_str()?.to_string();
            for part in rest {
                let part = path_value(part, file, root)?;
                let part = part.to_str()?;
                text = format!(
                    "{}/{}",
                    text.trim_end_matches('/'),
                    part.trim_start_matches('/')
                );
            }
            Some(PathBuf::from(text))
        }
        (b"expand_path", [relative, base @ ..]) if is_constant(&receiver, "File") => {
            let base = match base {
                [] => root.to_path_buf(),
                [base] => path_value(base, file, root)?,
                _ => return None,
            };
            Some(normalize(&base.join(path_value(relative, file, root)?)))
        }
        (b"dirname", [path]) if is_constant(&receiver, "File") => path_value(path, file, root)?
            .parent()
            .map(Path::to_path_buf),
        _ => None,
    }
}

fn is_constant(node: &Node<'_>, name: &str) -> bool {
    if let Some(read) = node.as_constant_read_node() {
        return node_name(read.name()) == name;
    }
    node.as_constant_path_node().is_some_and(|path| {
        path.parent().is_none() && path.name().is_some_and(|id| node_name(id) == name)
    })
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Receiver-less `load` calls anywhere in a file, with the files they read.
struct LoadScan<'f> {
    file: &'f Path,
    root: &'f Path,
    found: Vec<PathBuf>,
}

impl<'pr> Visit<'pr> for LoadScan<'_> {
    fn visit_call_node(&mut self, node: &CallNode<'pr>) {
        if node.receiver().is_none()
            && node.name().as_slice() == b"load"
            && let Some(path) = loaded_path(node, LoadKind::Load, self.file, self.root)
        {
            self.found.push(path);
        }
        ruby_prism::visit_call_node(self, node);
    }
}

/// `Foo::Bar` as written, and whether it starts with `::`.
fn constant_path(node: &Node<'_>) -> Option<(String, bool)> {
    if let Some(read) = node.as_constant_read_node() {
        return Some((node_name(read.name()).to_string(), false));
    }
    let path = node.as_constant_path_node()?;
    let name = node_name(path.name()?);
    match path.parent() {
        None => Some((name.to_string(), true)),
        Some(parent) => {
            let (prefix, absolute) = constant_path(&parent)?;
            Some((format!("{prefix}::{name}"), absolute))
        }
    }
}

/// Full names a constant may mean, innermost lexical scope first.
fn candidates(written: &str, absolute: bool, nesting: &[String]) -> Vec<String> {
    let mut names = Vec::new();
    if !absolute {
        for scope in nesting.iter().rev() {
            names.push(format!("{scope}::{written}"));
        }
    }
    names.push(written.to_string());
    names
}

fn qualified(prefix: Option<&str>, written: &str, absolute: bool) -> String {
    match prefix {
        Some(prefix) if !absolute => format!("{prefix}::{written}"),
        _ => written.to_string(),
    }
}

/// `include A, B` puts `A` above `B`, the same as `include B` followed by `include A`.
pub(super) fn include_call(call: &CallNode<'_>, nesting: &[String]) -> Option<Vec<Include>> {
    if call.receiver().is_some() {
        return None;
    }
    let prepend = match call.name().as_slice() {
        b"include" => false,
        b"prepend" => true,
        _ => return None,
    };
    let arguments: Vec<Node<'_>> = call
        .arguments()
        .map(|arguments| arguments.arguments().iter().collect())
        .unwrap_or_default();
    if arguments.is_empty() || call.block().is_some() {
        return Some(vec![Include {
            prepend,
            candidates: Vec::new(),
        }]);
    }
    Some(
        arguments
            .iter()
            .rev()
            .map(|argument| Include {
                prepend,
                candidates: constant_path(argument)
                    .map(|(written, absolute)| candidates(&written, absolute, nesting))
                    .unwrap_or_default(),
            })
            .collect(),
    )
}

pub(super) fn class_includes(
    body: Option<&StatementsNode<'_>>,
    nesting: &[String],
) -> Vec<Include> {
    let mut includes = Vec::new();
    for node in body.iter().flat_map(|body| body.body().iter()) {
        if let Some(call) = node.as_call_node()
            && let Some(more) = include_call(&call, nesting)
        {
            includes.extend(more);
        }
    }
    includes
}

fn collect_modules<'p>(
    statements: &StatementsNode<'p>,
    prefix: Option<&str>,
    nesting: &mut Vec<String>,
    file: FileRef,
    out: &mut HashMap<String, ModuleDef<'p>>,
) {
    for node in statements.body().iter() {
        let (constant, body, is_module) = if let Some(module) = node.as_module_node() {
            (module.constant_path(), module.body(), true)
        } else if let Some(class) = node.as_class_node() {
            (class.constant_path(), class.body(), false)
        } else {
            continue;
        };
        let Some((written, absolute)) = constant_path(&constant) else {
            continue;
        };
        let full = qualified(prefix, &written, absolute);
        let body = body.and_then(|body| body.as_statements_node());
        nesting.push(full.clone());
        if is_module {
            let module = out.entry(full.clone()).or_insert_with(|| ModuleDef {
                file,
                defs: Vec::new(),
                includes: Vec::new(),
                opaque: false,
            });
            if let Some(body) = &body {
                read_module_body(body, nesting, module);
            }
        }
        if let Some(body) = &body {
            collect_modules(body, Some(&full), nesting, file, out);
        }
        nesting.pop();
    }
}

/// Module-level calls that neither define instance methods nor run code we need.
const MODULE_DECLARATIONS: &[&str] = &[
    "private",
    "public",
    "protected",
    "module_function",
    "extend",
    "private_class_method",
    "public_class_method",
    "private_constant",
    "public_constant",
    "require",
    "require_relative",
    "class_methods",
];

fn read_module_body<'p>(body: &StatementsNode<'p>, nesting: &[String], module: &mut ModuleDef<'p>) {
    for node in body.body().iter() {
        match &node {
            Node::DefNode { .. } => {
                let mut defs = Vec::new();
                collect_def(node, false, module.file, &mut defs);
                module
                    .defs
                    .extend(defs.into_iter().filter(|def| !def.singleton));
            }
            Node::ModuleNode { .. }
            | Node::ClassNode { .. }
            | Node::SingletonClassNode { .. }
            | Node::ConstantWriteNode { .. }
            | Node::ConstantPathWriteNode { .. }
            | Node::ConstantOrWriteNode { .. } => {}
            Node::CallNode { .. } => {
                let Some(call) = node.as_call_node() else {
                    continue;
                };
                if let Some(includes) = include_call(&call, nesting) {
                    module.includes.extend(includes);
                } else if call.receiver().is_none()
                    && MODULE_DECLARATIONS.contains(&node_name(call.name()))
                {
                    let mut defs = Vec::new();
                    collect_def(node, false, module.file, &mut defs);
                    module
                        .defs
                        .extend(defs.into_iter().filter(|def| !def.singleton));
                } else {
                    module.opaque = true;
                }
            }
            _ => module.opaque = true,
        }
    }
}

/// An entry of a class's method lookup chain, highest priority first.
pub(super) enum Ancestor<'l, 'p> {
    Class,
    Module(&'l ModuleDef<'p>),
    /// A module we could not read: it may define any method.
    Unknown,
}

/// Resolves the modules a migration class includes. Files it would need but has not read
/// yet are collected in `needed`; the caller reads them and replays the migration again.
pub(super) struct Resolver<'l, 'm, 'p> {
    library: &'l Library<'p>,
    migration: &'l FileInfo<'p>,
    lookup: &'m mut FileLookup,
    pub(super) needed: Vec<PathBuf>,
}

impl<'l, 'm, 'p> Resolver<'l, 'm, 'p> {
    pub(super) fn new(
        library: &'l Library<'p>,
        migration: &'l FileInfo<'p>,
        lookup: &'m mut FileLookup,
    ) -> Self {
        Resolver {
            library,
            migration,
            lookup,
            needed: Vec::new(),
        }
    }

    fn file(&self, file: FileRef) -> &'l FileInfo<'p> {
        match file {
            FileRef::Migration => self.migration,
            FileRef::Library(index) => self.library.files[index],
        }
    }

    /// The file's status, asking for it when it exists but is not read yet.
    fn loaded(&mut self, path: &Path) -> Option<usize> {
        match self.lookup.status(path) {
            FileStatus::Loaded(index) => Some(index),
            FileStatus::Unread => {
                if !self.needed.iter().any(|needed| needed == path) {
                    self.needed.push(path.to_path_buf());
                }
                None
            }
            FileStatus::Missing => None,
        }
    }

    /// The first candidate name that a known file defines as a module, looking in the
    /// including file, the files it requires, and the autoload path for that name.
    fn find_module(&mut self, include: &Include, from: FileRef) -> Option<&'l ModuleDef<'p>> {
        let from_file = self.file(from);
        for name in &include.candidates {
            if let Some(module) = from_file.modules.get(name) {
                return Some(module);
            }
            let mut paths = from_file.requires.clone();
            let relative: PathBuf = name
                .split("::")
                .map(crate::rails::inflector::underscore)
                .collect::<Vec<_>>()
                .join("/")
                .into();
            for dir in self.lookup.autoload_dirs() {
                let mut path = dir.join(&relative);
                path.set_extension("rb");
                paths.push(path);
            }
            for path in paths {
                if let Some(index) = self.loaded(&path)
                    && let Some(module) = self.library.files[index].modules.get(name)
                {
                    return Some(module);
                }
            }
        }
        None
    }

    pub(super) fn class_ancestors(&mut self, includes: &[Include]) -> Vec<Ancestor<'l, 'p>> {
        let mut out = Vec::new();
        self.chain(
            includes,
            FileRef::Migration,
            Ancestor::Class,
            &mut out,
            &mut Vec::new(),
        );
        out
    }

    /// Ruby's lookup order: later prepends, the owner, then later includes, each module
    /// followed by its own chain.
    fn chain(
        &mut self,
        includes: &[Include],
        from: FileRef,
        owner: Ancestor<'l, 'p>,
        out: &mut Vec<Ancestor<'l, 'p>>,
        active: &mut Vec<*const ModuleDef<'p>>,
    ) {
        for include in includes.iter().rev().filter(|include| include.prepend) {
            self.expand(include, from, out, active);
        }
        out.push(owner);
        for include in includes.iter().rev().filter(|include| !include.prepend) {
            self.expand(include, from, out, active);
        }
    }

    fn expand(
        &mut self,
        include: &Include,
        from: FileRef,
        out: &mut Vec<Ancestor<'l, 'p>>,
        active: &mut Vec<*const ModuleDef<'p>>,
    ) {
        let Some(module) = self.find_module(include, from) else {
            out.push(Ancestor::Unknown);
            return;
        };
        let pointer: *const ModuleDef<'p> = module;
        if module.opaque || active.contains(&pointer) {
            out.push(Ancestor::Unknown);
            return;
        }
        if out
            .iter()
            .any(|seen| matches!(seen, Ancestor::Module(seen) if std::ptr::eq(*seen, module)))
        {
            return;
        }
        active.push(pointer);
        self.chain(
            &module.includes,
            module.file,
            Ancestor::Module(module),
            out,
            active,
        );
        active.pop();
    }

    /// Asks for every file that a `load` in the migration, its modules, or a loaded file
    /// may read.
    pub(super) fn request_loads(&mut self, ancestors: &[Ancestor<'l, 'p>]) {
        let mut pending = vec![FileRef::Migration];
        for ancestor in ancestors {
            if let Ancestor::Module(module) = ancestor {
                pending.push(module.file);
            }
        }
        let mut seen: Vec<FileRef> = Vec::new();
        while let Some(file) = pending.pop() {
            if seen.contains(&file) {
                continue;
            }
            seen.push(file);
            for path in self.file(file).loads.clone() {
                if let Some(index) = self.loaded(&path) {
                    pending.push(FileRef::Library(index));
                }
            }
        }
    }
}
