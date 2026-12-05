//! Rebuilds tables by replaying `db/migrate` when the app has no `db/schema.rb` or
//! `db/structure.sql`. A column type is produced only when the replay is sure; anything
//! it does not understand leaves the affected column, table, or schema `untyped`.

mod gem_statements;
mod sources;

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use ruby_prism::{BlockNode, CallNode, ClassNode, DefNode, Node, StatementsNode, Visit};

use self::gem_statements::{GemEffect, GemStatements};
use self::sources::{
    Ancestor, FileInfo, FileLookup, Library, LoadKind, Resolver, SourceFile, class_includes,
    loaded_path, parse_sources,
};
use super::inflector::{
    column_type_keyword_to_type, column_type_to_type, resolve_model_class_name,
};
use super::schema::{ColumnDef, TableDef, extract_structure_table_name};
use crate::types::Type;

#[derive(Clone, Debug, PartialEq)]
struct Column {
    name: String,
    ty: Type,
    not_null: bool,
    has_default: bool,
}

impl Column {
    fn untyped(name: &str) -> Self {
        Column {
            name: name.to_string(),
            ty: Type::Untyped,
            not_null: false,
            has_default: false,
        }
    }
}

/// `open`: columns we do not know may exist.
#[derive(Clone, Debug, Default, PartialEq)]
struct Table {
    columns: Vec<Column>,
    open: bool,
}

/// `open`: tables we do not know may exist.
#[derive(Debug, Default)]
struct Schema {
    tables: BTreeMap<String, Table>,
    open: bool,
}

#[derive(Clone, Debug)]
enum ColumnOp {
    Add(Column),
    Remove(String),
    Rename(String, String),
    Change {
        name: String,
        ty: Type,
        not_null: Option<bool>,
        has_default: Option<bool>,
    },
    SetNull(String, bool),
    SetDefault(String, bool),
    /// A computed column lost or gained its NOT NULL / default: no column keeps the flag.
    ClearNotNull,
    ClearDefaults,
    Open,
    Taint,
}

impl ColumnOp {
    /// The existing column the op needs, if any.
    fn target(&self) -> Option<&str> {
        match self {
            ColumnOp::Remove(name)
            | ColumnOp::Rename(name, _)
            | ColumnOp::Change { name, .. }
            | ColumnOp::SetNull(name, _)
            | ColumnOp::SetDefault(name, _) => Some(name),
            ColumnOp::Add(_)
            | ColumnOp::ClearNotNull
            | ColumnOp::ClearDefaults
            | ColumnOp::Open
            | ColumnOp::Taint => None,
        }
    }
}

impl Table {
    fn open_empty() -> Self {
        Table {
            columns: Vec::new(),
            open: true,
        }
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column.name == name)
    }

    fn taint(&mut self) -> bool {
        let mut changed = !self.open;
        self.open = true;
        for column in &mut self.columns {
            if column.ty != Type::Untyped || column.not_null || column.has_default {
                column.ty = Type::Untyped;
                column.not_null = false;
                column.has_default = false;
                changed = true;
            }
        }
        changed
    }

    fn column_or_untyped(&mut self, name: &str) -> &mut Column {
        let index = match self.position(name) {
            Some(index) => index,
            None => {
                self.columns.push(Column::untyped(name));
                self.columns.len() - 1
            }
        };
        &mut self.columns[index]
    }

    fn lacks_target(&self, op: &ColumnOp) -> bool {
        op.target()
            .is_some_and(|column| self.position(column).is_none())
    }

    /// A statement that ran on a column we do not have shows the table has columns we missed.
    fn apply(&mut self, op: &ColumnOp) {
        if self.lacks_target(op) {
            self.open = true;
        }
        match op {
            ColumnOp::Add(column) => match self.position(&column.name) {
                Some(index) => self.columns[index] = column.clone(),
                None => self.columns.push(column.clone()),
            },
            ColumnOp::Remove(name) => self.columns.retain(|column| &column.name != name),
            ColumnOp::Rename(old, new) => {
                if old == new {
                    return;
                }
                let moved = self.position(old);
                self.columns.retain(|column| &column.name != new);
                match moved.and_then(|_| self.position(old)) {
                    Some(index) => self.columns[index].name = new.clone(),
                    None => self.columns.push(Column::untyped(new)),
                }
            }
            ColumnOp::Change {
                name,
                ty,
                not_null,
                has_default,
            } => match self.position(name) {
                Some(index) => {
                    let column = &mut self.columns[index];
                    column.ty = ty.clone();
                    if let Some(not_null) = not_null {
                        column.not_null = *not_null;
                    }
                    if let Some(has_default) = has_default {
                        column.has_default = *has_default;
                    }
                }
                None => self.columns.push(Column {
                    name: name.clone(),
                    ty: ty.clone(),
                    not_null: not_null.unwrap_or(false),
                    has_default: has_default.unwrap_or(false),
                }),
            },
            ColumnOp::SetNull(name, not_null) => self.column_or_untyped(name).not_null = *not_null,
            ColumnOp::SetDefault(name, has_default) => {
                self.column_or_untyped(name).has_default = *has_default;
            }
            ColumnOp::ClearNotNull => {
                for column in &mut self.columns {
                    column.not_null = false;
                }
            }
            ColumnOp::ClearDefaults => {
                for column in &mut self.columns {
                    column.has_default = false;
                }
            }
            ColumnOp::Open => self.open = true,
            ColumnOp::Taint => {
                self.taint();
            }
        }
    }
}

impl Schema {
    fn taint_all(&mut self) -> bool {
        let mut changed = false;
        for table in self.tables.values_mut() {
            changed |= table.taint();
        }
        if !self.open {
            self.open = true;
            changed = true;
        }
        changed
    }
}

fn join_column(a: &Column, b: &Column) -> Column {
    Column {
        name: a.name.clone(),
        ty: if a.ty == b.ty {
            a.ty.clone()
        } else {
            Type::Untyped
        },
        not_null: a.not_null && b.not_null,
        has_default: a.has_default && b.has_default,
    }
}

fn join_table(a: &Table, b: &Table) -> Table {
    let mut columns = Vec::with_capacity(a.columns.len().max(b.columns.len()));
    for left in &a.columns {
        match b.columns.iter().find(|right| right.name == left.name) {
            Some(right) => columns.push(join_column(left, right)),
            None if b.open => columns.push(Column::untyped(&left.name)),
            None => columns.push(left.clone()),
        }
    }
    for right in &b.columns {
        if a.position(&right.name).is_none() {
            columns.push(if a.open {
                Column::untyped(&right.name)
            } else {
                right.clone()
            });
        }
    }
    Table {
        columns,
        open: a.open || b.open,
    }
}

fn join_slot(before: Option<Table>, after: Option<Table>, schema_open: bool) -> Option<Table> {
    match (before, after) {
        (None, None) => None,
        (Some(table), None) => Some(table),
        (Some(a), Some(b)) => Some(join_table(&a, &b)),
        (None, Some(table)) if !schema_open => Some(table),
        (None, Some(table)) => Some(join_table(&Table::open_empty(), &table)),
    }
}

pub(super) fn replay_migrations(root: &Path) -> Vec<TableDef> {
    let gems = GemStatements::detect(root);
    let files = migration_files(&root.join("db").join("migrate"));
    replay_schema(root, &files, &gems)
        .tables
        .into_iter()
        .filter(|(_, table)| !table.columns.is_empty())
        .map(|(table_name, table)| TableDef {
            class_name: resolve_model_class_name(root, &table_name),
            table_name,
            open: table.open,
            columns: table
                .columns
                .into_iter()
                .map(|column| ColumnDef {
                    nullable: !(column.not_null || column.has_default),
                    name: column.name,
                    col_type: column.ty,
                })
                .collect(),
            associations: Vec::new(),
        })
        .collect()
}

/// Replays the migrations in epochs. Project files a migration refers to are read between
/// epochs and parsed once per epoch; when a migration needs a file that is not read yet, the
/// epoch ends before that migration changes anything, and the next epoch starts with it.
fn replay_schema(root: &Path, files: &[PathBuf], gems: &GemStatements) -> Schema {
    let mut schema = Schema::default();
    let mut sources: Vec<SourceFile> = Vec::new();
    let mut lookup = FileLookup::new(root);
    let mut next = 0;
    while next < files.len() {
        let mut needed = Vec::new();
        {
            let parsed = parse_sources(&sources);
            let library = Library::new(&sources, &parsed, root);
            while next < files.len() {
                let path = &files[next];
                let Ok(source) = std::fs::read(path) else {
                    schema.taint_all();
                    next += 1;
                    continue;
                };
                match replay_file(path, &source, &library, &mut lookup, gems, &mut schema) {
                    Ok(()) => next += 1,
                    Err(paths) => {
                        needed = paths;
                        break;
                    }
                }
            }
        }
        lookup.read(needed, &mut sources);
    }
    schema
}

fn migration_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    collect_migration_files(dir, &mut files);
    files.sort_by(|a, b| compare_migration_paths(a, b));
    files
}

fn collect_migration_files(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            collect_migration_files(&path, files);
        } else if (file_type.is_file() || path.is_file())
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_migration_file_name)
        {
            files.push(path);
        }
    }
}

fn migration_version(name: &str) -> &str {
    let end = name
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(name.len());
    &name[..end]
}

fn is_migration_file_name(name: &str) -> bool {
    let version = migration_version(name);
    !version.is_empty() && name[version.len()..].starts_with('_') && name.ends_with(".rb")
}

fn compare_migration_names(a: &str, b: &str) -> Ordering {
    let va = migration_version(a).trim_start_matches('0');
    let vb = migration_version(b).trim_start_matches('0');
    va.len()
        .cmp(&vb.len())
        .then_with(|| va.cmp(vb))
        .then_with(|| a.cmp(b))
}

fn compare_migration_paths(a: &Path, b: &Path) -> Ordering {
    let name = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string()
    };
    compare_migration_names(&name(a), &name(b)).then_with(|| a.cmp(b))
}

/// The file a method or script comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum FileRef {
    Migration,
    Library(usize),
}

struct DefEntry<'pr> {
    name: String,
    singleton: bool,
    node: DefNode<'pr>,
    file: FileRef,
}

#[derive(Clone, Copy)]
enum Helper<'a, 'pr> {
    One(&'a DefEntry<'pr>),
    Ambiguous,
}

/// Methods a receiver-less call may reach: the migration class's own `def`s and the
/// instance methods of the modules it includes, in Ruby's lookup order.
struct Helpers<'a, 'pr> {
    instance: HashMap<&'a str, &'a DefEntry<'pr>>,
    singleton: HashMap<&'a str, &'a DefEntry<'pr>>,
    /// A module in the lookup chain could not be read, so methods below it may be hidden.
    incomplete: bool,
}

impl<'a, 'pr> Helpers<'a, 'pr> {
    fn build(class_defs: &'a [DefEntry<'pr>], ancestors: &[Ancestor<'a, 'pr>]) -> Self {
        let mut helpers = Helpers {
            instance: HashMap::new(),
            singleton: HashMap::new(),
            incomplete: false,
        };
        for def in class_defs.iter().filter(|def| def.singleton) {
            helpers.singleton.insert(&def.name, def);
        }
        for ancestor in ancestors {
            let defs: &'a [DefEntry<'pr>] = match ancestor {
                Ancestor::Class => class_defs,
                Ancestor::Module(module) => &module.defs,
                Ancestor::Unknown => {
                    helpers.incomplete = true;
                    break;
                }
            };
            for def in defs.iter().rev().filter(|def| !def.singleton) {
                helpers.instance.entry(&def.name).or_insert(def);
            }
        }
        helpers
    }

    fn get(&self, name: &str) -> Option<Helper<'a, 'pr>> {
        match (self.instance.get(name), self.singleton.get(name)) {
            (Some(def), None) | (None, Some(def)) => Some(Helper::One(def)),
            (Some(_), Some(_)) => Some(Helper::Ambiguous),
            (None, None) => None,
        }
    }
}

/// Replays one migration. `Err` lists project files it needs that are not read yet; the
/// schema is unchanged then.
fn replay_file(
    path: &Path,
    source: &[u8],
    library: &Library<'_>,
    lookup: &mut FileLookup,
    gems: &GemStatements,
    schema: &mut Schema,
) -> Result<(), Vec<PathBuf>> {
    let parse_result = ruby_prism::parse(source);
    if parse_result.errors().next().is_some() {
        schema.taint_all();
        return Ok(());
    }
    let root = parse_result.node();
    let Some(program) = root.as_program_node() else {
        schema.taint_all();
        return Ok(());
    };
    let mut nesting = Vec::new();
    let Some(class) = find_migration_class(&program.statements(), &mut nesting) else {
        schema.taint_all();
        return Ok(());
    };
    let root_dir = lookup.root().to_path_buf();
    let file = FileInfo::analyze(
        path,
        FileRef::Migration,
        Some(program.statements()),
        &root_dir,
    );
    let class_body = class.body().and_then(|body| body.as_statements_node());
    let includes = class_includes(class_body.as_ref(), &nesting);
    let mut resolver = Resolver::new(library, &file, lookup);
    let ancestors = resolver.class_ancestors(&includes);
    resolver.request_loads(&ancestors);
    if !resolver.needed.is_empty() {
        return Err(resolver.needed);
    }

    let base = migration_base(class.superclass());
    let defs = collect_defs(&class);
    let helpers = Helpers::build(&defs, &ancestors);
    let Some(entry) = helpers
        .instance
        .get("change")
        .or_else(|| helpers.instance.get("up"))
        .or_else(|| helpers.singleton.get("up"))
        .copied()
    else {
        if matches!(base, MigrationBase::Other) || helpers.incomplete {
            schema.taint_all();
        }
        return Ok(());
    };

    let mut walker = Walker {
        schema,
        helpers: &helpers,
        library,
        lookup,
        migration: path,
        gems,
        timestamps_not_null: matches!(base, MigrationBase::Migration(Some(version)) if version >= 5.0),
        optional: false,
        jumped: false,
        reverted: false,
        changed: false,
        frames: Vec::new(),
        active_helpers: vec![entry.name.clone()],
        active_scripts: Vec::new(),
        in_script: false,
        with_options: None,
    };
    walker.walk_def(&entry.node, entry.file, Vec::new());
    Ok(())
}

/// Finds the migration class and the full names of the scopes it is nested in, itself last.
fn find_migration_class<'pr>(
    statements: &StatementsNode<'pr>,
    nesting: &mut Vec<String>,
) -> Option<ClassNode<'pr>> {
    for node in statements.body().iter() {
        if let Some(class) = node.as_class_node() {
            nesting.push(scoped_name(nesting, &class.constant_path()));
            return Some(class);
        }
        if let Some(module) = node.as_module_node()
            && let Some(body) = module.body()
            && let Some(body) = body.as_statements_node()
        {
            nesting.push(scoped_name(nesting, &module.constant_path()));
            if let Some(class) = find_migration_class(&body, nesting) {
                return Some(class);
            }
            nesting.pop();
        }
    }
    None
}

fn scoped_name(nesting: &[String], constant: &Node<'_>) -> String {
    let written = constant_name(constant);
    match nesting.last() {
        Some(scope) => format!("{scope}::{written}"),
        None => written,
    }
}

fn constant_name(node: &Node<'_>) -> String {
    if let Some(read) = node.as_constant_read_node() {
        return node_name(read.name()).to_string();
    }
    if let Some(path) = node.as_constant_path_node() {
        let name = path.name().map(node_name).unwrap_or_default();
        return match path.parent() {
            Some(parent) => format!("{}::{name}", constant_name(&parent)),
            None => name.to_string(),
        };
    }
    String::new()
}

enum MigrationBase {
    /// `ActiveRecord::Migration` (`None`) or `ActiveRecord::Migration[version]`.
    Migration(Option<f64>),
    Other,
}

fn is_active_record_migration(node: &Node<'_>) -> bool {
    let Some(path) = node.as_constant_path_node() else {
        return false;
    };
    if path.name().map(|name| name.as_slice()) != Some(b"Migration") {
        return false;
    }
    match path.parent() {
        Some(parent) => {
            if let Some(read) = parent.as_constant_read_node() {
                read.name().as_slice() == b"ActiveRecord"
            } else if let Some(top) = parent.as_constant_path_node() {
                top.parent().is_none()
                    && top.name().map(|name| name.as_slice()) == Some(b"ActiveRecord")
            } else {
                false
            }
        }
        None => false,
    }
}

fn migration_base(superclass: Option<Node<'_>>) -> MigrationBase {
    let Some(superclass) = superclass else {
        return MigrationBase::Other;
    };
    if is_active_record_migration(&superclass) {
        return MigrationBase::Migration(None);
    }
    if let Some(call) = superclass.as_call_node()
        && call.name().as_slice() == b"[]"
        && call.block().is_none()
        && call
            .receiver()
            .is_some_and(|receiver| is_active_record_migration(&receiver))
        && let Some(arguments) = call.arguments()
    {
        let mut args = arguments.arguments().iter();
        if let (Some(arg), None) = (args.next(), args.next())
            && let Some(float) = arg.as_float_node()
        {
            return MigrationBase::Migration(Some(float.value()));
        }
    }
    MigrationBase::Other
}

fn collect_defs<'pr>(class: &ClassNode<'pr>) -> Vec<DefEntry<'pr>> {
    let mut defs = Vec::new();
    let Some(body) = class.body() else {
        return defs;
    };
    let Some(statements) = body.as_statements_node() else {
        return defs;
    };
    for node in statements.body().iter() {
        collect_def(node, false, FileRef::Migration, &mut defs);
    }
    defs
}

fn collect_def<'pr>(
    node: Node<'pr>,
    in_singleton_class: bool,
    file: FileRef,
    defs: &mut Vec<DefEntry<'pr>>,
) {
    if let Some(def) = node.as_def_node() {
        let singleton = match def.receiver() {
            None => in_singleton_class,
            Some(receiver) if receiver.as_self_node().is_some() => true,
            Some(_) => return,
        };
        defs.push(DefEntry {
            name: String::from_utf8_lossy(def.name().as_slice()).into_owned(),
            singleton,
            node: def,
            file,
        });
    } else if let Some(singleton_class) = node.as_singleton_class_node() {
        if singleton_class.expression().as_self_node().is_none() {
            return;
        }
        if let Some(body) = singleton_class.body()
            && let Some(statements) = body.as_statements_node()
        {
            for node in statements.body().iter() {
                collect_def(node, true, file, defs);
            }
        }
    } else if let Some(call) = node.as_call_node()
        && call.receiver().is_none()
        && call.block().is_none()
        && matches!(
            call.name().as_slice(),
            b"private" | b"protected" | b"public" | b"module_function"
        )
        && let Some(arguments) = call.arguments()
    {
        let mut args = arguments.arguments().iter();
        if let (Some(arg), None) = (args.next(), args.next())
            && arg.as_def_node().is_some()
        {
            collect_def(arg, in_singleton_class, file, defs);
        }
    }
}

fn node_name(id: ruby_prism::ConstantId<'_>) -> &str {
    std::str::from_utf8(id.as_slice()).unwrap_or("")
}

fn literal_name(node: &Node<'_>) -> Option<String> {
    if let Some(string) = node.as_string_node() {
        return Some(String::from_utf8_lossy(string.unescaped()).into_owned());
    }
    node.as_symbol_node()
        .map(|symbol| String::from_utf8_lossy(symbol.unescaped()).into_owned())
}

fn is_true(node: &Node<'_>) -> bool {
    node.as_true_node().is_some()
}

fn is_false(node: &Node<'_>) -> bool {
    node.as_false_node().is_some()
}

fn is_nil(node: &Node<'_>) -> bool {
    node.as_nil_node().is_some()
}

/// A literal that can never evaluate to `nil` (a dynamic value might, which means no default).
fn is_non_nil_literal(node: &Node<'_>) -> bool {
    matches!(
        node,
        Node::StringNode { .. }
            | Node::InterpolatedStringNode { .. }
            | Node::SymbolNode { .. }
            | Node::InterpolatedSymbolNode { .. }
            | Node::IntegerNode { .. }
            | Node::FloatNode { .. }
            | Node::RationalNode { .. }
            | Node::ImaginaryNode { .. }
            | Node::TrueNode { .. }
            | Node::FalseNode { .. }
            | Node::ArrayNode { .. }
            | Node::HashNode { .. }
            | Node::LambdaNode { .. }
    )
}

fn is_local_read(node: &Node<'_>, name: &str) -> bool {
    node.as_local_variable_read_node()
        .is_some_and(|read| node_name(read.name()) == name)
}

fn is_implicit_receiver(receiver: Option<&Node<'_>>) -> bool {
    let Some(receiver) = receiver else {
        return true;
    };
    if receiver.as_self_node().is_some() {
        return true;
    }
    receiver.as_call_node().is_some_and(|call| {
        call.name().as_slice() == b"class"
            && call.arguments().is_none()
            && call.block().is_none()
            && call
                .receiver()
                .is_some_and(|inner| inner.as_self_node().is_some())
    })
}

fn is_connection_receiver(receiver: Option<&Node<'_>>) -> bool {
    receiver
        .and_then(|receiver| receiver.as_call_node())
        .is_some_and(|call| call.name().as_slice() == b"connection" && call.arguments().is_none())
}

fn block_param(block: &BlockNode<'_>) -> Option<String> {
    let parameters = block.parameters()?;
    let parameters = parameters.as_block_parameters_node()?.parameters()?;
    let first = parameters.requireds().iter().next()?;
    let required = first.as_required_parameter_node()?;
    Some(node_name(required.name()).to_string())
}

#[derive(Default)]
struct Options<'pr> {
    entries: Vec<(String, Node<'pr>)>,
    dynamic: bool,
}

impl<'pr> Options<'pr> {
    fn get(&self, key: &str) -> Option<&Node<'pr>> {
        self.entries
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    fn read(elements: ruby_prism::NodeList<'pr>) -> Self {
        let mut options = Options::default();
        for element in elements.iter() {
            match element.as_assoc_node() {
                Some(assoc) => match assoc.key().as_symbol_node() {
                    Some(key) => options.entries.push((
                        String::from_utf8_lossy(key.unescaped()).into_owned(),
                        assoc.value(),
                    )),
                    None => options.dynamic = true,
                },
                None => options.dynamic = true,
            }
        }
        options
    }

    /// `if_not_exists:` makes an add a no-op when the target already exists.
    fn if_not_exists(&self) -> bool {
        self.get("if_not_exists")
            .is_some_and(|value| !is_false(value) && !is_nil(value))
    }
}

struct CallArgs<'pr> {
    positionals: Vec<Node<'pr>>,
    options: Options<'pr>,
    splat: bool,
}

/// The elements of `*[...]` / `*%i[...]`, which pass them as separate arguments. A hash
/// element would stay positional, so such arrays are not expanded.
fn literal_splat<'pr>(node: &Node<'pr>) -> Option<Vec<Node<'pr>>> {
    let array = node.as_splat_node()?.expression()?.as_array_node()?;
    let elements: Vec<Node<'pr>> = array.elements().iter().collect();
    let plain = elements.iter().all(|element| {
        !matches!(
            element,
            Node::SplatNode { .. } | Node::HashNode { .. } | Node::KeywordHashNode { .. }
        )
    });
    plain.then_some(elements)
}

impl<'pr> CallArgs<'pr> {
    fn read(call: &CallNode<'pr>) -> Self {
        let mut args = CallArgs {
            positionals: Vec::new(),
            options: Options::default(),
            splat: false,
        };
        let Some(arguments) = call.arguments() else {
            return args;
        };
        let mut nodes: Vec<Node<'pr>> = Vec::new();
        for node in arguments.arguments().iter() {
            match literal_splat(&node) {
                Some(elements) => nodes.extend(elements),
                None => nodes.push(node),
            }
        }
        if let Some(last) = nodes.last() {
            if let Some(hash) = last.as_keyword_hash_node() {
                args.options = Options::read(hash.elements());
                nodes.pop();
            } else if let Some(hash) = last.as_hash_node() {
                args.options = Options::read(hash.elements());
                nodes.pop();
            }
        }
        args.splat = nodes.iter().any(|node| {
            matches!(
                node,
                Node::SplatNode { .. } | Node::ForwardingArgumentsNode { .. }
            )
        });
        args.positionals = nodes;
        args
    }

    /// An extra positional where the options would go hides the real options.
    fn expect_at_most(&mut self, count: usize) {
        if self.positionals.len() > count {
            self.options.dynamic = true;
        }
    }
}

fn base_type(node: &Node<'_>) -> Type {
    literal_name(node).map_or(Type::Untyped, |keyword| column_type_to_type(&keyword))
}

fn column_from(name: &str, base: Type, options: &Options<'_>) -> Column {
    if options.dynamic {
        return Column::untyped(name);
    }
    let ty = match options.get("array") {
        None => base,
        Some(value) if is_true(value) => Type::Array(Some(Box::new(base))),
        Some(value) if is_false(value) || is_nil(value) => base,
        Some(_) => Type::Untyped,
    };
    Column {
        name: name.to_string(),
        ty,
        not_null: options.get("null").is_some_and(is_false),
        has_default: options.get("default").is_some_and(is_non_nil_literal),
    }
}

fn change_op(name: &str, base: Type, options: &Options<'_>) -> ColumnOp {
    if options.dynamic {
        return ColumnOp::Change {
            name: name.to_string(),
            ty: Type::Untyped,
            not_null: Some(false),
            has_default: Some(false),
        };
    }
    let column = column_from(name, base, options);
    ColumnOp::Change {
        name: name.to_string(),
        ty: column.ty,
        not_null: options.get("null").map(is_false),
        has_default: options.get("default").map(is_non_nil_literal),
    }
}

fn reference_ops(name: &str, options: &Options<'_>, unknown: &ColumnOp) -> Vec<ColumnOp> {
    let id = format!("{name}_id");
    if options.dynamic {
        return vec![ColumnOp::Add(Column::untyped(&id)), unknown.clone()];
    }
    let ty = options.get("type").map_or(Type::Integer, base_type);
    let not_null = options.get("null").is_some_and(is_false);
    let mut ops = vec![ColumnOp::Add(Column {
        name: id,
        ty,
        not_null,
        has_default: options.get("default").is_some_and(is_non_nil_literal),
    })];
    match options.get("polymorphic") {
        None => {}
        Some(value) if is_false(value) || is_nil(value) => {}
        Some(value) if is_true(value) || value.as_hash_node().is_some() => {
            ops.push(ColumnOp::Add(Column {
                name: format!("{name}_type"),
                ty: Type::String,
                // Rails 4.2 reads NULL for the type column from the polymorphic hash.
                not_null: not_null && is_true(value),
                has_default: false,
            }));
        }
        Some(_) => ops.push(unknown.clone()),
    }
    ops
}

fn remove_reference_ops(name: &str, options: &Options<'_>) -> Vec<ColumnOp> {
    let mut ops = vec![ColumnOp::Remove(format!("{name}_id"))];
    if options.dynamic {
        ops.push(ColumnOp::Taint);
        return ops;
    }
    match options.get("polymorphic") {
        None => {}
        Some(value) if is_false(value) || is_nil(value) => {}
        Some(value) if is_true(value) || value.as_hash_node().is_some() => {
            ops.push(ColumnOp::Remove(format!("{name}_type")));
        }
        Some(_) => ops.push(ColumnOp::Taint),
    }
    ops
}

fn timestamp_ops(options: &Options<'_>, default_not_null: bool) -> Vec<ColumnOp> {
    let (not_null, has_default) = if options.dynamic {
        (false, false)
    } else {
        let not_null = match options.get("null") {
            None => default_not_null,
            Some(value) => is_false(value),
        };
        (
            not_null,
            options.get("default").is_some_and(is_non_nil_literal),
        )
    };
    let ty = column_type_to_type("datetime");
    ["created_at", "updated_at"]
        .into_iter()
        .map(|name| {
            ColumnOp::Add(Column {
                name: name.to_string(),
                ty: ty.clone(),
                not_null,
                has_default,
            })
        })
        .collect()
}

/// `change_column_default`'s third argument: a value, or `from:`/`to:` changes.
fn new_default(positional: Option<&Node<'_>>, options: &Options<'_>) -> Option<bool> {
    if let Some(value) = positional {
        return Some(is_non_nil_literal(value));
    }
    if options.dynamic {
        return Some(false);
    }
    if options.get("from").is_some()
        && let Some(to) = options.get("to")
    {
        return Some(is_non_nil_literal(to));
    }
    (!options.entries.is_empty()).then_some(true)
}

/// `ActiveRecord::ModelSchema.derive_join_table_name`.
fn join_table_name(a: &str, b: &str) -> String {
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    for (index, byte) in first.bytes().enumerate().rev() {
        if byte != b'_' {
            continue;
        }
        let prefix = &first[..=index];
        if first.len() > prefix.len() && second.len() > prefix.len() && second.starts_with(prefix) {
            return format!(
                "{prefix}{}_{}",
                &first[prefix.len()..],
                &second[prefix.len()..]
            );
        }
    }
    format!("{first}_{second}")
}

const SCHEMA_STATEMENTS: &[&str] = &[
    "create_table",
    "change_table",
    "drop_table",
    "rename_table",
    "add_column",
    "add_columns",
    "remove_column",
    "remove_columns",
    "rename_column",
    "change_column",
    "change_column_null",
    "change_column_default",
    "add_reference",
    "add_belongs_to",
    "remove_reference",
    "remove_belongs_to",
    "add_timestamps",
    "remove_timestamps",
    "create_join_table",
    "drop_join_table",
];

/// Receiver-less calls that do not change tables or columns.
const HARMLESS_CALLS: &[&str] = &[
    "add_index",
    "remove_index",
    "rename_index",
    "add_foreign_key",
    "remove_foreign_key",
    "add_check_constraint",
    "remove_check_constraint",
    "validate_constraint",
    "validate_check_constraint",
    "validate_foreign_key",
    "add_exclusion_constraint",
    "remove_exclusion_constraint",
    "add_unique_constraint",
    "remove_unique_constraint",
    "change_column_comment",
    "change_table_comment",
    "enable_extension",
    "disable_extension",
    "create_enum",
    "drop_enum",
    "rename_enum",
    "add_enum_value",
    "rename_enum_value",
    "create_schema",
    "drop_schema",
    "index_exists?",
    "index_name_exists?",
    "column_exists?",
    "table_exists?",
    "data_source_exists?",
    "view_exists?",
    "foreign_key_exists?",
    "check_constraint_exists?",
    "foreign_keys",
    "indexes",
    "columns",
    "tables",
    "index_name",
    "say",
    "announce",
    "write",
    "connection",
    "quote",
    "quote_column_name",
    "quote_table_name",
    "quote_string",
    "quoted_true",
    "quoted_false",
    "adapter_name",
    "current_database",
    "primary_key",
    "extension_enabled?",
    "select_all",
    "select_one",
    "select_value",
    "select_values",
    "select_rows",
    "disable_ddl_transaction!",
    "transaction_open?",
    "puts",
    "print",
    "p",
    "pp",
    "warn",
    "raise",
    "fail",
    "abort",
    "exit",
    "exit!",
    "require",
    "require_relative",
    "sleep",
    "format",
    "sprintf",
    "rand",
    "loop",
    "catch",
    "throw",
    "lambda",
    "proc",
    "block_given?",
    "Integer",
    "Float",
    "String",
    "Array",
    "Hash",
];

/// `t.<name>` calls inside a table block that do not change columns.
const HARMLESS_TABLE_CALLS: &[&str] = &[
    "index",
    "remove_index",
    "rename_index",
    "foreign_key",
    "remove_foreign_key",
    "check_constraint",
    "remove_check_constraint",
    "exclusion_constraint",
    "remove_exclusion_constraint",
    "unique_constraint",
    "remove_unique_constraint",
    "index_exists?",
    "column_exists?",
    "foreign_key_exists?",
    "check_constraint_exists?",
];

enum BlockItem<'pr> {
    Ops {
        ops: Vec<ColumnOp>,
        conditional: bool,
    },
    Run(Node<'pr>),
}

/// The code a frame runs: a method body or the top level of a loaded script.
#[derive(Clone, Copy)]
enum Scope<'a, 'pr> {
    Def(&'a DefNode<'pr>),
    Script(&'a StatementsNode<'pr>),
}

struct Frame<'a, 'pr> {
    scope: Scope<'a, 'pr>,
    file: FileRef,
    /// Parameters bound to the literal the caller passed; none of them is reassigned.
    bindings: Vec<(String, Node<'pr>)>,
}

/// The receiver-less `with_options(...) do ... end` block being walked.
struct WithOptions<'pr> {
    defaults: Options<'pr>,
    /// The block parameter when the block takes one; calls on it get the defaults.
    /// Without one, receiver-less calls get them.
    param: Option<String>,
    /// The `with_options` call, used as a stand-in for a default value we cannot copy.
    call: CallNode<'pr>,
}

struct Walker<'s, 'a, 'pr> {
    schema: &'s mut Schema,
    helpers: &'a Helpers<'a, 'pr>,
    library: &'a Library<'pr>,
    lookup: &'a FileLookup,
    migration: &'a Path,
    gems: &'a GemStatements,
    timestamps_not_null: bool,
    /// Inside a region that may run zero or more times.
    optional: bool,
    /// A `return` / `next` / `break` / ... was seen earlier in the current method.
    jumped: bool,
    reverted: bool,
    changed: bool,
    frames: Vec<Frame<'a, 'pr>>,
    active_helpers: Vec<String>,
    active_scripts: Vec<usize>,
    /// Inside a loaded script, where `self` is the top-level object, not the migration.
    in_script: bool,
    with_options: Option<WithOptions<'pr>>,
}

impl<'a, 'pr> Walker<'_, 'a, 'pr> {
    fn is_optional(&self) -> bool {
        self.optional || self.jumped
    }

    fn taint_all(&mut self) {
        self.changed |= self.schema.taint_all();
    }

    fn set_schema_open(&mut self) {
        if !self.schema.open {
            self.schema.open = true;
            self.changed = true;
        }
    }

    fn edit_table(&mut self, name: &str, conditional: bool, edit: impl FnOnce(&mut Option<Table>)) {
        if !self.reverted && !conditional && !self.is_optional() {
            let mut slot = self.schema.tables.remove(name);
            edit(&mut slot);
            if let Some(table) = slot {
                self.schema.tables.insert(name.to_string(), table);
            }
            self.changed = true;
            return;
        }
        let before = self.schema.tables.get(name).cloned();
        let after = if self.reverted {
            let mut table = before.clone().unwrap_or_else(Table::open_empty);
            table.taint();
            Some(table)
        } else {
            let mut slot = before.clone();
            edit(&mut slot);
            join_slot(before.clone(), slot, self.schema.open)
        };
        if after != before {
            self.changed = true;
            match after {
                Some(table) => {
                    self.schema.tables.insert(name.to_string(), table);
                }
                None => {
                    self.schema.tables.remove(name);
                }
            }
        }
    }

    fn apply_ops(&mut self, table: &str, conditional: bool, ops: Vec<ColumnOp>) {
        // A statement that may not have run cannot have run on a table, or on a column of a
        // fully known table, that does not exist: it would have raised.
        let may_skip = conditional || self.is_optional();
        if may_skip
            && !self.reverted
            && !self.schema.open
            && !self.schema.tables.contains_key(table)
        {
            return;
        }
        self.edit_table(table, conditional, |slot| {
            let table = slot.get_or_insert_with(Table::open_empty);
            for op in &ops {
                if may_skip && !table.open && table.lacks_target(op) {
                    continue;
                }
                table.apply(op);
            }
        });
    }

    /// A statement on a computed table name may have run on any table. Each table joins
    /// the ops whose column it has; an add only opens the table, because the new column
    /// cannot be placed.
    fn apply_ops_to_any_table(&mut self, ops: &[ColumnOp]) {
        if self.reverted {
            self.taint_all();
            return;
        }
        for table in self.schema.tables.values_mut() {
            let mut after = table.clone();
            for op in ops {
                if after.lacks_target(op) {
                    continue;
                }
                match op {
                    ColumnOp::Add(_) => after.open = true,
                    _ => after.apply(op),
                }
            }
            let joined = join_table(table, &after);
            if joined != *table {
                *table = joined;
                self.changed = true;
            }
        }
    }

    fn taint_table(&mut self, table: &str) {
        self.apply_ops(table, false, vec![ColumnOp::Taint]);
    }

    /// Runs a method body; a jump inside it makes only the rest of that method optional.
    fn walk_def(
        &mut self,
        def: &'a DefNode<'pr>,
        file: FileRef,
        bindings: Vec<(String, Node<'pr>)>,
    ) {
        self.frames.push(Frame {
            scope: Scope::Def(def),
            file,
            bindings,
        });
        if let Some(parameters) = def.parameters() {
            self.region(&parameters.as_node());
        }
        let saved = self.jumped;
        self.jumped = false;
        let saved_options = self.with_options.take();
        if let Some(body) = def.body() {
            self.run_node(&body);
        }
        self.with_options = saved_options;
        self.jumped = saved;
        self.frames.pop();
    }

    fn run_node(&mut self, node: &Node<'pr>) {
        if let Some(statements) = node.as_statements_node() {
            for statement in statements.body().iter() {
                self.run_node(&statement);
            }
        } else if let Some(parentheses) = node.as_parentheses_node() {
            if let Some(body) = parentheses.body() {
                self.run_node(&body);
            }
        } else if let Some(begin) = node.as_begin_node()
            && begin.rescue_clause().is_none()
            && begin.else_clause().is_none()
        {
            if let Some(statements) = begin.statements() {
                self.run_node(&statements.as_node());
            }
            if let Some(ensure) = begin.ensure_clause()
                && let Some(statements) = ensure.statements()
            {
                self.run_node(&statements.as_node());
            }
        } else if let Some(call) = node.as_call_node() {
            self.run_call(&call);
        } else {
            self.region(node);
        }
    }

    /// Code that may run zero or more times: repeat until no table changes (a fixpoint).
    fn region(&mut self, node: &Node<'pr>) {
        if self.optional {
            self.visit(node);
            return;
        }
        self.optional = true;
        loop {
            self.changed = false;
            self.visit(node);
            if !self.changed {
                break;
            }
        }
        self.optional = false;
    }

    fn region_block(&mut self, call: &CallNode<'pr>) {
        if let Some(block) = call.block() {
            self.region(&block);
        }
    }

    fn run_block_body(&mut self, call: &CallNode<'pr>) {
        let Some(block) = call.block() else {
            return;
        };
        match block.as_block_node() {
            Some(block) => {
                if let Some(body) = block.body() {
                    self.run_node(&body);
                }
            }
            None => self.region(&block),
        }
    }

    fn run_call(&mut self, call: &CallNode<'pr>) {
        let receiver = call.receiver();
        if let Some(receiver) = &receiver {
            self.region(receiver);
        }
        if let Some(arguments) = call.arguments() {
            for argument in arguments.arguments().iter() {
                self.region(&argument);
            }
        }
        let name = node_name(call.name());
        let via_merger = self.via_merger(receiver.as_ref());
        let implicit = via_merger || is_implicit_receiver(receiver.as_ref());
        if implicit
            && !self.in_script
            && let Some(helper) = self.helpers.get(name)
        {
            self.inline_helper(name, helper, call, via_merger);
            self.region_block(call);
            return;
        }
        if SCHEMA_STATEMENTS.contains(&name) {
            self.schema_statement(name, call, via_merger);
            return;
        }
        if implicit && let Some(effect) = self.gems.effect(name) {
            self.gem_statement(effect, call, via_merger);
            return;
        }
        match name {
            "reversible" if implicit => self.reversible(call),
            "revert" if implicit => {
                if call.arguments().is_some() {
                    self.taint_all();
                    self.region_block(call);
                } else {
                    let saved = self.reverted;
                    self.reverted = true;
                    self.run_block_body(call);
                    self.reverted = saved;
                }
            }
            "up_only" | "say_with_time" | "suppress_messages" if implicit => {
                self.run_block_body(call);
            }
            "with_options" if implicit => self.with_options_block(call, via_merger),
            "load" if implicit => self.load_script(call),
            "transaction" => self.run_block_body(call),
            "execute" | "exec_query" => self.raw_sql(call),
            "update" | "insert" | "delete" | "exec_update" | "exec_delete" | "exec_insert"
                if implicit || is_connection_receiver(receiver.as_ref()) =>
            {
                self.raw_sql(call);
            }
            "up" | "down" | "change" | "migrate" if !implicit => {
                self.taint_all();
                self.region_block(call);
            }
            _ if implicit => {
                if !HARMLESS_CALLS.contains(&name) {
                    self.taint_all();
                }
                self.region_block(call);
            }
            _ => self.region_block(call),
        }
    }

    /// Whether the call goes through the `with_options` block's option merger.
    fn via_merger(&self, receiver: Option<&Node<'pr>>) -> bool {
        let Some(with) = &self.with_options else {
            return false;
        };
        match &with.param {
            None => is_implicit_receiver(receiver),
            Some(param) => receiver.is_some_and(|receiver| is_local_read(receiver, param)),
        }
    }

    /// A call through the merger gets extra options, so its arguments are not bound.
    fn inline_helper(
        &mut self,
        name: &str,
        helper: Helper<'a, 'pr>,
        call: &CallNode<'pr>,
        via_merger: bool,
    ) {
        let Helper::One(def) = helper else {
            self.taint_all();
            return;
        };
        if self.active_helpers.iter().any(|active| active == name) {
            self.taint_all();
            return;
        }
        let bindings = if via_merger {
            Vec::new()
        } else {
            self.bind_arguments(&def.node, call)
        };
        self.active_helpers.push(name.to_string());
        self.walk_def(&def.node, def.file, bindings);
        self.active_helpers.pop();
    }

    /// Binds parameters to the literal arguments of a call, following Ruby's argument
    /// assignment. A call whose shape we do not follow binds nothing.
    fn bind_arguments(&self, def: &DefNode<'pr>, call: &CallNode<'pr>) -> Vec<(String, Node<'pr>)> {
        let mut bound = Vec::new();
        let Some(parameters) = def.parameters() else {
            return bound;
        };
        if parameters.posts().iter().next().is_some() {
            return bound;
        }
        let mut arguments: Vec<Node<'pr>> = call
            .arguments()
            .map(|arguments| arguments.arguments().iter().collect())
            .unwrap_or_default();
        if arguments.iter().any(|argument| {
            matches!(
                argument,
                Node::SplatNode { .. } | Node::ForwardingArgumentsNode { .. }
            )
        }) {
            return bound;
        }
        let takes_keywords =
            parameters.keywords().iter().next().is_some() || parameters.keyword_rest().is_some();
        let mut keywords = Options::default();
        if takes_keywords
            && let Some(hash) = arguments
                .last()
                .and_then(|last| last.as_keyword_hash_node())
        {
            keywords = Options::read(hash.elements());
            arguments.pop();
        }
        let requireds: Vec<Node<'pr>> = parameters.requireds().iter().collect();
        let optionals: Vec<Node<'pr>> = parameters.optionals().iter().collect();
        let has_rest = parameters.rest().is_some();
        if arguments.len() < requireds.len()
            || (!has_rest && arguments.len() > requireds.len() + optionals.len())
        {
            return bound;
        }
        let mut bind = |name: &str, value: Option<Node<'pr>>| {
            if let Some(value) = value
                && parameter_is_stable(def, name)
            {
                bound.push((name.to_string(), value));
            }
        };
        for (parameter, argument) in requireds.iter().zip(&arguments) {
            if let Some(parameter) = parameter.as_required_parameter_node() {
                bind(node_name(parameter.name()), self.literal_value(argument));
            }
        }
        for (index, parameter) in optionals.iter().enumerate() {
            let Some(parameter) = parameter.as_optional_parameter_node() else {
                continue;
            };
            let value = match arguments.get(requireds.len() + index) {
                Some(argument) => self.literal_value(argument),
                None => copy_literal(&parameter.value()),
            };
            bind(node_name(parameter.name()), value);
        }
        if keywords.dynamic {
            return bound;
        }
        for parameter in parameters.keywords().iter() {
            if let Some(required) = parameter.as_required_keyword_parameter_node() {
                let name = node_name(required.name());
                bind(
                    name,
                    keywords
                        .get(name)
                        .and_then(|value| self.literal_value(value)),
                );
            } else if let Some(optional) = parameter.as_optional_keyword_parameter_node() {
                let name = node_name(optional.name());
                let value = match keywords.get(name) {
                    Some(value) => self.literal_value(value),
                    None => copy_literal(&optional.value()),
                };
                bind(name, value);
            }
        }
        bound
    }

    /// A literal argument, or a parameter of the current method bound to one.
    fn literal_value(&self, node: &Node<'pr>) -> Option<Node<'pr>> {
        copy_literal(node).or_else(|| self.bound_value(node))
    }

    fn bound_value(&self, node: &Node<'pr>) -> Option<Node<'pr>> {
        let read = node.as_local_variable_read_node()?;
        let name = node_name(read.name());
        let frame = self.frames.last()?;
        frame
            .bindings
            .iter()
            .find(|(bound, _)| bound == name)
            .and_then(|(_, value)| copy_literal(value))
    }

    /// The call's arguments with bound parameters replaced by their literal and, through
    /// the option merger, the `with_options` defaults added under explicit options.
    fn call_args(&self, call: &CallNode<'pr>, via_merger: bool) -> CallArgs<'pr> {
        let mut args = CallArgs::read(call);
        for node in &mut args.positionals {
            if let Some(value) = self.bound_value(node) {
                *node = value;
            }
        }
        for (_, node) in &mut args.options.entries {
            if let Some(value) = self.bound_value(node) {
                *node = value;
            }
        }
        if via_merger && let Some(with) = &self.with_options {
            for (key, value) in &with.defaults.entries {
                if args.options.get(key).is_none() {
                    let value = copy_option_value(value).unwrap_or_else(|| with.call.as_node());
                    args.options.entries.push((key.clone(), value));
                }
            }
            args.options.dynamic |= with.defaults.dynamic;
        }
        args
    }

    fn current_path(&self) -> &'a Path {
        let library: &'a Library<'pr> = self.library;
        match self.frames.last().map(|frame| frame.file) {
            Some(FileRef::Library(index)) => library.file(index).path,
            _ => self.migration,
        }
    }

    /// `with_options(hash) do ... end` from ActiveSupport: calls through the merger get the
    /// hash as default options. A block without a parameter is `instance_eval`ed, so its
    /// receiver-less calls go through the merger; otherwise calls on the parameter do.
    fn with_options_block(&mut self, call: &CallNode<'pr>, via_merger: bool) {
        let block = call.block().and_then(|block| block.as_block_node());
        let merger = call.as_node().as_call_node();
        let (Some(block), Some(merger)) = (block, merger) else {
            self.taint_all();
            self.region_block(call);
            return;
        };
        let mut args = self.call_args(call, via_merger);
        let mut defaults = std::mem::take(&mut args.options);
        if args.splat || !args.positionals.is_empty() {
            defaults.dynamic = true;
        }
        let param = match block.parameters() {
            None => None,
            Some(_) => match block_param(&block) {
                Some(param)
                    if !block
                        .body()
                        .is_some_and(|body| variable_use(&body, &param).written) =>
                {
                    Some(param)
                }
                _ => {
                    self.taint_all();
                    self.region_block(call);
                    return;
                }
            },
        };
        let saved = self.with_options.replace(WithOptions {
            defaults,
            param,
            call: merger,
        });
        if let Some(body) = block.body() {
            self.run_node(&body);
        }
        self.with_options = saved;
    }

    /// `load` of a project file runs its top level with `self` as the top-level object.
    fn load_script(&mut self, call: &CallNode<'pr>) {
        let library: &'a Library<'pr> = self.library;
        let script = loaded_path(
            call,
            LoadKind::Load,
            self.current_path(),
            self.lookup.root(),
        )
        .and_then(|path| self.lookup.loaded(&path))
        .filter(|index| !self.active_scripts.contains(index))
        .and_then(|index| {
            library
                .file(index)
                .program
                .as_ref()
                .map(|program| (index, program))
        });
        let Some((index, program)) = script else {
            self.taint_all();
            return;
        };
        self.active_scripts.push(index);
        let saved_script = std::mem::replace(&mut self.in_script, true);
        let saved_options = self.with_options.take();
        let saved_jumped = std::mem::replace(&mut self.jumped, false);
        self.frames.push(Frame {
            scope: Scope::Script(program),
            file: FileRef::Library(index),
            bindings: Vec::new(),
        });
        self.run_node(&program.as_node());
        self.frames.pop();
        self.jumped = saved_jumped;
        self.with_options = saved_options;
        self.in_script = saved_script;
        self.active_scripts.pop();
    }

    fn gem_statement(&mut self, effect: GemEffect, call: &CallNode<'pr>, via_merger: bool) {
        if effect == GemEffect::RunBlock {
            self.run_block_body(call);
            return;
        }
        let args = self.call_args(call, via_merger);
        let name = if args.splat {
            None
        } else {
            args.positionals.first().and_then(literal_name)
        };
        match (effect, name) {
            (GemEffect::CreateRelation | GemEffect::TaintRelation, Some(name)) => {
                self.taint_table(&name);
            }
            (GemEffect::CreateRelation, None) => self.set_schema_open(),
            (GemEffect::DropRelation, Some(name)) => {
                self.edit_table(&name, false, |slot| *slot = None);
            }
            _ => self.taint_all(),
        }
        self.region_block(call);
    }

    fn reversible(&mut self, call: &CallNode<'pr>) {
        let Some(block) = call.block().and_then(|block| block.as_block_node()) else {
            self.region_block(call);
            return;
        };
        let Some(body) = block.body() else {
            return;
        };
        let (Some(param), Some(statements)) = (block_param(&block), body.as_statements_node())
        else {
            self.region(&body);
            return;
        };
        for statement in statements.body().iter() {
            let direction = statement.as_call_node().filter(|inner| {
                inner.arguments().is_none()
                    && inner
                        .receiver()
                        .is_some_and(|receiver| is_local_read(&receiver, &param))
                    && matches!(inner.name().as_slice(), b"up" | b"down")
            });
            let Some(direction) = direction else {
                self.region(&statement);
                continue;
            };
            // Under `revert` the `down` branch runs; everything is tainted there anyway.
            if direction.name().as_slice() == b"up" || self.reverted {
                self.run_block_body(&direction);
            }
        }
    }

    fn schema_statement(&mut self, name: &str, call: &CallNode<'pr>, via_merger: bool) {
        let mut args = self.call_args(call, via_merger);
        if args.splat {
            self.taint_all();
            self.region_block(call);
            return;
        }
        match name {
            "create_table" => self.create_table(call, args),
            "change_table" => self.change_table(call, args),
            "drop_table" => {
                for node in &args.positionals {
                    match literal_name(node) {
                        Some(table) => self.edit_table(&table, false, |slot| *slot = None),
                        None => self.taint_all(),
                    }
                }
                if args.positionals.is_empty() {
                    self.taint_all();
                }
                self.region_block(call);
            }
            "rename_table" => {
                let names: Vec<Option<String>> =
                    args.positionals.iter().map(literal_name).collect();
                match names.as_slice() {
                    [Some(old), Some(new)] => {
                        let moved = self
                            .schema
                            .tables
                            .get(old)
                            .cloned()
                            .unwrap_or_else(Table::open_empty);
                        self.edit_table(old, false, |slot| *slot = None);
                        self.edit_table(new, false, |slot| *slot = Some(moved));
                    }
                    [Some(table), ..] => {
                        let table = table.clone();
                        self.taint_table(&table);
                    }
                    _ => self.taint_all(),
                }
                self.region_block(call);
            }
            "create_join_table" => {
                self.set_schema_open();
                self.region_block(call);
            }
            "drop_join_table" => {
                let table = match args.options.get("table_name") {
                    Some(value) => literal_name(value),
                    None if args.options.dynamic => None,
                    None => match args.positionals.as_slice() {
                        [a, b] => literal_name(a)
                            .zip(literal_name(b))
                            .map(|(a, b)| join_table_name(&a, &b)),
                        _ => None,
                    },
                };
                match table {
                    Some(table) => self.edit_table(&table, false, |slot| *slot = None),
                    None => self.taint_all(),
                }
                self.region_block(call);
            }
            _ => {
                let Some(table) = args.positionals.first().and_then(literal_name) else {
                    match self.column_statement(name, &mut args) {
                        Some((ops, _)) if !args.positionals.is_empty() => {
                            self.apply_ops_to_any_table(&ops);
                        }
                        _ => self.taint_all(),
                    }
                    self.region_block(call);
                    return;
                };
                let (ops, conditional) = self
                    .column_statement(name, &mut args)
                    .unwrap_or_else(|| (vec![ColumnOp::Taint], false));
                self.apply_ops(&table, conditional, ops);
                self.region_block(call);
            }
        }
    }

    /// Table-first column statements. `None` means wrong arity.
    fn column_statement(
        &self,
        name: &str,
        args: &mut CallArgs<'pr>,
    ) -> Option<(Vec<ColumnOp>, bool)> {
        let positionals = &args.positionals;
        let column_name = |index: usize| positionals.get(index).and_then(literal_name);
        let ops = match name {
            "add_column" => {
                args.expect_at_most(3);
                let positionals = &args.positionals;
                if positionals.len() < 3 {
                    return None;
                }
                let op = match literal_name(&positionals[1]) {
                    Some(name) => ColumnOp::Add(column_from(
                        &name,
                        base_type(&positionals[2]),
                        &args.options,
                    )),
                    None => ColumnOp::Open,
                };
                return Some((vec![op], args.options.if_not_exists()));
            }
            "add_columns" => {
                if positionals.len() < 2 {
                    return None;
                }
                let base = match args.options.get("type") {
                    Some(value) => base_type(value),
                    None if args.options.dynamic => Type::Untyped,
                    None => return None,
                };
                let ops = positionals[1..]
                    .iter()
                    .map(|node| match literal_name(node) {
                        Some(name) => {
                            ColumnOp::Add(column_from(&name, base.clone(), &args.options))
                        }
                        None => ColumnOp::Open,
                    })
                    .collect();
                return Some((ops, args.options.if_not_exists()));
            }
            "remove_column" => {
                if positionals.len() < 2 {
                    return None;
                }
                vec![column_name(1).map_or(ColumnOp::Taint, ColumnOp::Remove)]
            }
            "remove_columns" => {
                if positionals.len() < 2 {
                    return None;
                }
                (1..positionals.len())
                    .map(|index| column_name(index).map_or(ColumnOp::Taint, ColumnOp::Remove))
                    .collect()
            }
            "rename_column" => {
                if positionals.len() != 3 {
                    return None;
                }
                match (column_name(1), column_name(2)) {
                    (Some(old), Some(new)) => vec![ColumnOp::Rename(old, new)],
                    _ => vec![ColumnOp::Taint],
                }
            }
            "change_column" => {
                args.expect_at_most(3);
                let positionals = &args.positionals;
                if positionals.len() < 3 {
                    return None;
                }
                match literal_name(&positionals[1]) {
                    Some(name) => vec![change_op(&name, base_type(&positionals[2]), &args.options)],
                    None => vec![ColumnOp::Taint],
                }
            }
            "change_column_null" => {
                if !(3..=4).contains(&positionals.len()) {
                    return None;
                }
                match column_name(1) {
                    Some(name) => vec![ColumnOp::SetNull(name, is_false(&positionals[2]))],
                    None => vec![ColumnOp::ClearNotNull],
                }
            }
            "change_column_default" => {
                if !(2..=3).contains(&positionals.len()) {
                    return None;
                }
                let has_default = new_default(positionals.get(2), &args.options)?;
                match column_name(1) {
                    Some(name) => vec![ColumnOp::SetDefault(name, has_default)],
                    None => vec![ColumnOp::ClearDefaults],
                }
            }
            "add_reference" | "add_belongs_to" => {
                args.expect_at_most(2);
                if args.positionals.len() < 2 {
                    return None;
                }
                let ops = match literal_name(&args.positionals[1]) {
                    Some(name) => reference_ops(&name, &args.options, &ColumnOp::Open),
                    None => vec![ColumnOp::Open],
                };
                return Some((ops, args.options.if_not_exists()));
            }
            "remove_reference" | "remove_belongs_to" => {
                args.expect_at_most(2);
                if args.positionals.len() < 2 {
                    return None;
                }
                match literal_name(&args.positionals[1]) {
                    Some(name) => remove_reference_ops(&name, &args.options),
                    None => vec![ColumnOp::Taint],
                }
            }
            "add_timestamps" => {
                args.expect_at_most(1);
                return Some((
                    timestamp_ops(&args.options, self.timestamps_not_null),
                    args.options.if_not_exists(),
                ));
            }
            "remove_timestamps" => vec![
                ColumnOp::Remove("created_at".to_string()),
                ColumnOp::Remove("updated_at".to_string()),
            ],
            _ => return None,
        };
        Some((ops, false))
    }

    fn create_table(&mut self, call: &CallNode<'pr>, mut args: CallArgs<'pr>) {
        args.expect_at_most(1);
        let options = &args.options;
        let Some(table_name) = args.positionals.first().and_then(literal_name) else {
            if options.dynamic || options.get("force").is_some() || args.positionals.is_empty() {
                self.taint_all();
            } else {
                self.set_schema_open();
            }
            self.region_block(call);
            return;
        };
        if options
            .get("temporary")
            .is_some_and(|value| !is_false(value) && !is_nil(value))
        {
            self.taint_table(&table_name);
            self.region_block(call);
            return;
        }
        let conditional = options.dynamic || options.if_not_exists();
        if !options.dynamic && options.get("as").is_some() {
            self.edit_table(&table_name, conditional, |slot| {
                *slot = Some(Table::open_empty());
            });
            self.region_block(call);
            return;
        }

        let mut table = Table::default();
        if options.dynamic {
            table.open = true;
        } else {
            let id_type = match options.get("id") {
                None => Some(Type::Integer),
                Some(value) if is_true(value) => Some(Type::Integer),
                Some(value) if is_false(value) || is_nil(value) => None,
                Some(value) => Some(base_type(value)),
            };
            if let Some(ty) = id_type {
                let key = match options.get("primary_key") {
                    None => Some("id".to_string()),
                    Some(value) if is_nil(value) => Some("id".to_string()),
                    Some(value) if value.as_array_node().is_some() => None,
                    Some(value) => {
                        let name = literal_name(value);
                        if name.is_none() {
                            table.open = true;
                        }
                        name
                    }
                };
                if let Some(name) = key {
                    table.columns.push(Column {
                        name,
                        ty,
                        not_null: true,
                        has_default: false,
                    });
                }
            }
        }

        let items = self.read_table_block(call, true);
        let mut ops = Vec::new();
        for item in items {
            match item {
                BlockItem::Run(node) => self.region(&node),
                BlockItem::Ops { ops: more, .. } => ops.extend(more),
            }
        }
        for op in &ops {
            table.apply(op);
        }
        self.edit_table(&table_name, conditional, |slot| *slot = Some(table));
    }

    fn change_table(&mut self, call: &CallNode<'pr>, args: CallArgs<'pr>) {
        let Some(table_name) = args.positionals.first().and_then(literal_name) else {
            if args.positionals.is_empty() {
                self.taint_all();
                self.region_block(call);
                return;
            }
            let mut all = Vec::new();
            for item in self.read_table_block(call, false) {
                match item {
                    BlockItem::Ops { ops, .. } => all.extend(ops),
                    BlockItem::Run(node) => self.region(&node),
                }
            }
            self.apply_ops_to_any_table(&all);
            return;
        };
        let items = self.read_table_block(call, false);
        let mut pending: Vec<ColumnOp> = Vec::new();
        for item in items {
            match item {
                BlockItem::Ops {
                    ops,
                    conditional: false,
                } => pending.extend(ops),
                BlockItem::Ops {
                    ops,
                    conditional: true,
                } => {
                    if !pending.is_empty() {
                        self.apply_ops(&table_name, false, std::mem::take(&mut pending));
                    }
                    self.apply_ops(&table_name, true, ops);
                }
                BlockItem::Run(node) => {
                    if !pending.is_empty() {
                        self.apply_ops(&table_name, false, std::mem::take(&mut pending));
                    }
                    self.region(&node);
                }
            }
        }
        if !pending.is_empty() {
            self.apply_ops(&table_name, false, pending);
        }
    }

    /// Splits a `create_table` / `change_table` block into column ops on `t` and other code.
    fn read_table_block(&self, call: &CallNode<'pr>, in_create: bool) -> Vec<BlockItem<'pr>> {
        let unknown = if in_create {
            ColumnOp::Open
        } else {
            ColumnOp::Taint
        };
        let unusable = |node: Option<Node<'pr>>| {
            let mut items = vec![BlockItem::Ops {
                ops: vec![unknown.clone()],
                conditional: false,
            }];
            items.extend(node.map(BlockItem::Run));
            items
        };
        let Some(block_node) = call.block() else {
            return Vec::new();
        };
        let Some(block) = block_node.as_block_node() else {
            return unusable(Some(block_node));
        };
        let Some(body) = block.body() else {
            return Vec::new();
        };
        let Some(param) = block_param(&block) else {
            return unusable(Some(body));
        };
        let Some(statements) = body.as_statements_node() else {
            return unusable(Some(body));
        };
        if variable_use(&body, &param).written {
            return unusable(Some(body));
        }
        let mut items = Vec::new();
        for statement in statements.body().iter() {
            let table_call = statement.as_call_node().filter(|inner| {
                inner
                    .receiver()
                    .is_some_and(|receiver| is_local_read(&receiver, &param))
            });
            let Some(table_call) = table_call else {
                if variable_use(&statement, &param).read {
                    items.push(BlockItem::Ops {
                        ops: vec![unknown.clone()],
                        conditional: false,
                    });
                }
                items.push(BlockItem::Run(statement));
                continue;
            };
            if let Some(arguments) = table_call.arguments() {
                for argument in arguments.arguments().iter() {
                    items.push(BlockItem::Run(argument));
                }
            }
            if let Some(block) = table_call.block() {
                items.push(BlockItem::Run(block));
            }
            let (ops, conditional) = self.table_block_ops(&table_call, &unknown);
            items.push(BlockItem::Ops { ops, conditional });
        }
        items
    }

    fn table_block_ops(&self, call: &CallNode<'pr>, unknown: &ColumnOp) -> (Vec<ColumnOp>, bool) {
        let mut args = self.call_args(call, false);
        if args.splat {
            return (vec![unknown.clone()], false);
        }
        let method = node_name(call.name());
        let positionals = &args.positionals;
        let names = |ops_for: &dyn Fn(String) -> Vec<ColumnOp>, missing: &ColumnOp| {
            if positionals.is_empty() {
                return vec![ColumnOp::Taint];
            }
            positionals
                .iter()
                .flat_map(|node| match literal_name(node) {
                    Some(name) => ops_for(name),
                    None => vec![missing.clone()],
                })
                .collect::<Vec<_>>()
        };
        let conditional = args.options.if_not_exists();
        let ops = match method {
            "primary_key" => {
                args.expect_at_most(2);
                let positionals = &args.positionals;
                match positionals.first() {
                    None => vec![ColumnOp::Taint],
                    Some(name_node) => match literal_name(name_node) {
                        Some(name) => {
                            let base = positionals.get(1).map_or(Type::Integer, base_type);
                            let mut column = column_from(&name, base, &args.options);
                            column.not_null = true;
                            vec![ColumnOp::Add(column)]
                        }
                        None => vec![ColumnOp::Open],
                    },
                }
            }
            "column" => {
                args.expect_at_most(2);
                let positionals = &args.positionals;
                if positionals.len() < 2 {
                    vec![ColumnOp::Taint]
                } else {
                    match literal_name(&positionals[0]) {
                        Some(name) => vec![ColumnOp::Add(column_from(
                            &name,
                            base_type(&positionals[1]),
                            &args.options,
                        ))],
                        None => vec![ColumnOp::Open],
                    }
                }
            }
            "references" | "belongs_to" => names(
                &|name| reference_ops(&name, &args.options, &ColumnOp::Open),
                &ColumnOp::Open,
            ),
            "timestamps" => {
                if positionals.is_empty() {
                    timestamp_ops(&args.options, self.timestamps_not_null)
                } else {
                    vec![ColumnOp::Taint]
                }
            }
            "remove" => names(&|name| vec![ColumnOp::Remove(name)], &ColumnOp::Taint),
            "rename" => match positionals.as_slice() {
                [old, new] => match (literal_name(old), literal_name(new)) {
                    (Some(old), Some(new)) => vec![ColumnOp::Rename(old, new)],
                    _ => vec![ColumnOp::Taint],
                },
                _ => vec![ColumnOp::Taint],
            },
            "change" => {
                args.expect_at_most(2);
                let positionals = &args.positionals;
                if positionals.len() < 2 {
                    vec![ColumnOp::Taint]
                } else {
                    match literal_name(&positionals[0]) {
                        Some(name) => {
                            vec![change_op(&name, base_type(&positionals[1]), &args.options)]
                        }
                        None => vec![ColumnOp::Taint],
                    }
                }
            }
            "change_default" => match (
                positionals.first(),
                new_default(positionals.get(1), &args.options),
            ) {
                (Some(name_node), Some(has_default)) if positionals.len() <= 2 => {
                    match literal_name(name_node) {
                        Some(name) => vec![ColumnOp::SetDefault(name, has_default)],
                        None => vec![ColumnOp::ClearDefaults],
                    }
                }
                _ => vec![ColumnOp::Taint],
            },
            "change_null" => match positionals.as_slice() {
                [name_node, null, ..] if positionals.len() <= 3 => match literal_name(name_node) {
                    Some(name) => vec![ColumnOp::SetNull(name, is_false(null))],
                    None => vec![ColumnOp::ClearNotNull],
                },
                _ => vec![ColumnOp::Taint],
            },
            "remove_references" | "remove_belongs_to" => names(
                &|name| remove_reference_ops(&name, &args.options),
                &ColumnOp::Taint,
            ),
            "remove_timestamps" => vec![
                ColumnOp::Remove("created_at".to_string()),
                ColumnOp::Remove("updated_at".to_string()),
            ],
            _ if HARMLESS_TABLE_CALLS.contains(&method) => Vec::new(),
            _ if column_type_keyword_to_type(method).is_some() => {
                let base = column_type_to_type(method);
                names(
                    &|name| {
                        vec![ColumnOp::Add(column_from(
                            &name,
                            base.clone(),
                            &args.options,
                        ))]
                    },
                    &ColumnOp::Open,
                )
            }
            _ => vec![unknown.clone()],
        };
        (ops, conditional)
    }

    fn raw_sql(&mut self, call: &CallNode<'pr>) {
        let first = call
            .arguments()
            .and_then(|arguments| arguments.arguments().iter().next());
        let alternatives = first.and_then(|node| self.sql_alternatives(&node, &mut Vec::new()));
        match alternatives {
            None => self.taint_all(),
            Some(alternatives) => {
                for parts in alternatives {
                    for effect in classify_sql(&sql_text(&parts)) {
                        match effect {
                            SqlEffect::TaintTables(tables) => {
                                for table in tables {
                                    self.taint_table(&table);
                                }
                            }
                            SqlEffect::SchemaOpen => self.set_schema_open(),
                            SqlEffect::TaintAll => self.taint_all(),
                        }
                    }
                }
            }
        }
        self.region_block(call);
    }

    /// Possible static texts of a SQL argument; `None` when a variable cannot be resolved.
    fn sql_alternatives(
        &self,
        node: &Node<'pr>,
        resolving: &mut Vec<String>,
    ) -> Option<Vec<Vec<SqlPart>>> {
        if let Some(string) = node.as_string_node() {
            return Some(vec![vec![SqlPart::Lit(
                String::from_utf8_lossy(string.unescaped()).into_owned(),
            )]]);
        }
        if let Some(interpolated) = node.as_interpolated_string_node() {
            return Some(vec![interpolated_parts(&interpolated, &|node| {
                self.bound_value(node)
                    .and_then(|value| literal_name(&value))
            })]);
        }
        if let Some(parentheses) = node.as_parentheses_node()
            && let Some(body) = parentheses.body()
            && let Some(statements) = body.as_statements_node()
        {
            let mut body = statements.body().iter();
            if let (Some(inner), None) = (body.next(), body.next()) {
                return self.sql_alternatives(&inner, resolving);
            }
        }
        if let Some(call) = node.as_call_node()
            && call.block().is_none()
            && let Some(receiver) = call.receiver()
        {
            let name = call.name();
            let arguments: Vec<Node<'pr>> = call
                .arguments()
                .map(|arguments| arguments.arguments().iter().collect())
                .unwrap_or_default();
            match (name.as_slice(), arguments.as_slice()) {
                (b"squish" | b"strip" | b"strip_heredoc" | b"freeze" | b"chomp", []) => {
                    return self.sql_alternatives(&receiver, resolving);
                }
                (b"+", [right]) => {
                    let left = self.sql_alternatives(&receiver, resolving)?;
                    let right = self.sql_alternatives(right, resolving)?;
                    return Some(concat_alternatives(left, right));
                }
                _ => {}
            }
        }
        if let Some(bound) = self.bound_value(node) {
            return self.sql_alternatives(&bound, resolving);
        }
        if let Some(read) = node.as_local_variable_read_node() {
            let name = node_name(read.name()).to_string();
            if resolving.contains(&name) {
                return None;
            }
            let scope = self.frames.last()?.scope;
            let scan = scan_local_writes(scope, &name);
            if scan.unresolvable || scan.writes.is_empty() {
                return None;
            }
            resolving.push(name.clone());
            let mut alternatives = Vec::new();
            for value in &scan.writes {
                match self.sql_alternatives(value, resolving) {
                    Some(more) => alternatives.extend(more),
                    None => {
                        resolving.pop();
                        return None;
                    }
                }
            }
            resolving.pop();
            return Some(alternatives);
        }
        Some(vec![vec![SqlPart::Dynamic]])
    }
}

impl<'pr> Visit<'pr> for Walker<'_, '_, 'pr> {
    fn visit_call_node(&mut self, node: &CallNode<'pr>) {
        self.run_call(node);
    }

    fn visit_return_node(&mut self, node: &ruby_prism::ReturnNode<'pr>) {
        self.jumped = true;
        ruby_prism::visit_return_node(self, node);
    }

    fn visit_next_node(&mut self, node: &ruby_prism::NextNode<'pr>) {
        self.jumped = true;
        ruby_prism::visit_next_node(self, node);
    }

    fn visit_break_node(&mut self, node: &ruby_prism::BreakNode<'pr>) {
        self.jumped = true;
        ruby_prism::visit_break_node(self, node);
    }

    /// `super` runs a method we do not read.
    fn visit_super_node(&mut self, node: &ruby_prism::SuperNode<'pr>) {
        self.taint_all();
        ruby_prism::visit_super_node(self, node);
    }

    fn visit_forwarding_super_node(&mut self, node: &ruby_prism::ForwardingSuperNode<'pr>) {
        self.taint_all();
        ruby_prism::visit_forwarding_super_node(self, node);
    }

    fn visit_redo_node(&mut self, _node: &ruby_prism::RedoNode<'pr>) {
        self.jumped = true;
    }

    fn visit_retry_node(&mut self, _node: &ruby_prism::RetryNode<'pr>) {
        self.jumped = true;
    }

    fn visit_def_node(&mut self, _node: &DefNode<'pr>) {}

    fn visit_class_node(&mut self, _node: &ClassNode<'pr>) {}

    fn visit_module_node(&mut self, _node: &ruby_prism::ModuleNode<'pr>) {}

    fn visit_singleton_class_node(&mut self, _node: &ruby_prism::SingletonClassNode<'pr>) {}
}

#[derive(Clone, Debug, PartialEq)]
enum SqlPart {
    Lit(String),
    Dynamic,
}

/// `bound` gives the text of an interpolated parameter bound to a literal.
fn interpolated_parts<'pr>(
    node: &ruby_prism::InterpolatedStringNode<'pr>,
    bound: &dyn Fn(&Node<'pr>) -> Option<String>,
) -> Vec<SqlPart> {
    let mut parts = Vec::new();
    for part in node.parts().iter() {
        if let Some(string) = part.as_string_node() {
            parts.push(SqlPart::Lit(
                String::from_utf8_lossy(string.unescaped()).into_owned(),
            ));
        } else if let Some(nested) = part.as_interpolated_string_node() {
            parts.extend(interpolated_parts(&nested, bound));
        } else if let Some(text) = embedded_single(&part).and_then(|inner| bound(&inner)) {
            parts.push(SqlPart::Lit(text));
        } else {
            parts.push(SqlPart::Dynamic);
        }
    }
    parts
}

fn embedded_single<'pr>(node: &Node<'pr>) -> Option<Node<'pr>> {
    let statements = node.as_embedded_statements_node()?.statements()?;
    let mut body = statements.body().iter();
    match (body.next(), body.next()) {
        (Some(inner), None) => Some(inner),
        _ => None,
    }
}

/// Several alternatives on both sides collapse to one dynamic text, which keeps the
/// count linear in the number of assignments.
fn concat_alternatives(left: Vec<Vec<SqlPart>>, right: Vec<Vec<SqlPart>>) -> Vec<Vec<SqlPart>> {
    if left.len() > 1 && right.len() > 1 {
        return vec![vec![SqlPart::Dynamic]];
    }
    let mut out = Vec::with_capacity(left.len() * right.len());
    for l in &left {
        for r in &right {
            let mut parts = l.clone();
            parts.extend(r.iter().cloned());
            out.push(parts);
        }
    }
    out
}

const SQL_PLACEHOLDER: char = '\u{FFFC}';

fn sql_text(parts: &[SqlPart]) -> String {
    let mut text = String::new();
    for part in parts {
        match part {
            SqlPart::Lit(literal) => text.push_str(literal),
            SqlPart::Dynamic => text.push(SQL_PLACEHOLDER),
        }
    }
    text
}

#[derive(Debug, PartialEq)]
enum SqlEffect {
    TaintTables(Vec<String>),
    SchemaOpen,
    TaintAll,
}

fn classify_sql(text: &str) -> Vec<SqlEffect> {
    let mut effects = Vec::new();
    for statement in split_sql(text) {
        let statement = statement.trim();
        if !statement.is_empty() {
            classify_sql_statement(statement, &mut effects);
        }
    }
    effects
}

/// Splits SQL at `;` outside quoted text, dollar-quoted bodies (`$$ ... $$`,
/// `$tag$ ... $tag$`), and comments, which are dropped. A quote that never closes is read
/// as plain text: splitting too often only makes a statement unknown, while merging two
/// statements could hide the second.
fn split_sql(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        let quoted_end = match ch {
            '\'' | '"' | '`' => find_char(&chars, index + 1, ch).map(|end| end + 1),
            '$' if index == 0 || !is_sql_identifier_char(chars[index - 1]) => {
                dollar_quote_end(&chars, index)
            }
            _ => None,
        };
        if let Some(end) = quoted_end {
            current.extend(&chars[index..end]);
            index = end;
            continue;
        }
        match (ch, next) {
            (';', _) => {
                statements.push(std::mem::take(&mut current));
                index += 1;
            }
            ('-', Some('-')) => {
                current.push(' ');
                index = find_char(&chars, index, '\n').unwrap_or(chars.len());
            }
            ('/', Some('*')) => {
                current.push(' ');
                index = find_str(&chars, index + 2, &['*', '/']).map_or(chars.len(), |end| end + 2);
            }
            _ => {
                current.push(ch);
                index += 1;
            }
        }
    }
    statements.push(current);
    statements
}

fn is_sql_identifier_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

fn find_char(chars: &[char], from: usize, target: char) -> Option<usize> {
    (from..chars.len()).find(|&index| chars[index] == target)
}

fn find_str(chars: &[char], from: usize, target: &[char]) -> Option<usize> {
    (from..chars.len()).find(|&index| chars[index..].starts_with(target))
}

/// The end of a dollar-quoted body that starts at `start`, after its closing tag.
fn dollar_quote_end(chars: &[char], start: usize) -> Option<usize> {
    let mut end = start + 1;
    while end < chars.len() && chars[end] != '$' {
        let ch = chars[end];
        let valid = ch == '_' || ch.is_alphabetic() || (end > start + 1 && ch.is_ascii_digit());
        if !valid {
            return None;
        }
        end += 1;
    }
    if end >= chars.len() {
        return None;
    }
    let tag = &chars[start..=end];
    find_str(chars, end + 1, tag).map(|close| close + tag.len())
}

fn sql_table_name(token: &str) -> Option<String> {
    let token = token.split('(').next()?.trim();
    if token.is_empty() || token.contains(SQL_PLACEHOLDER) {
        return None;
    }
    let name = extract_structure_table_name(token)?;
    let valid = !name.is_empty()
        && !name
            .chars()
            .any(|ch| matches!(ch, '"' | '`' | '[' | ']' | ',' | ')' | '\'') || ch.is_whitespace());
    valid.then_some(name)
}

fn taint_names(names: Vec<String>, effects: &mut Vec<SqlEffect>) {
    let mut all = Vec::with_capacity(names.len());
    for name in names {
        let lower = name.to_ascii_lowercase();
        if lower != name {
            all.push(lower);
        }
        all.push(name);
    }
    effects.push(SqlEffect::TaintTables(all));
}

fn classify_sql_statement(statement: &str, effects: &mut Vec<SqlEffect>) {
    let words: Vec<&str> = statement.split_whitespace().collect();
    let is = |index: usize, keyword: &str| sql_word_is(&words, index, keyword);
    let first = words.first().copied().unwrap_or_default();
    let keyword = first.to_ascii_lowercase();
    match keyword.as_str() {
        // Data and session settings.
        "insert" | "update" | "delete" | "truncate" | "set" | "reset" => {}
        // Transaction control. A rollback only undoes changes, and raw SQL never adds a type.
        "begin" | "commit" | "end" | "rollback" | "savepoint" | "release" => {}
        "start" if is(1, "transaction") => {}
        // Locks, statistics, maintenance, privileges, and comments.
        "lock" | "analyze" | "analyse" | "vacuum" | "reindex" | "grant" | "revoke" => {}
        "comment" if is(1, "on") => {}
        "refresh" if is(1, "materialized") && is(2, "view") => {}
        "select" | "with" => {
            // `SELECT ... INTO new_table` creates a table we do not model.
            if words.iter().any(|word| word.eq_ignore_ascii_case("into")) {
                effects.push(SqlEffect::SchemaOpen);
            }
        }
        "create" => classify_sql_create(&words, effects),
        "drop" => classify_sql_drop(&words, effects),
        "alter" => classify_sql_alter(&words, effects),
        _ => effects.push(SqlEffect::TaintAll),
    }
}

fn sql_word_is(words: &[&str], index: usize, keyword: &str) -> bool {
    words
        .get(index)
        .is_some_and(|word| word.eq_ignore_ascii_case(keyword))
}

/// Objects whose creation or plain drop cannot change a table's columns. Creating a
/// function or trigger does not run it.
const SQL_OBJECTS_WITHOUT_COLUMNS: &[&str] = &[
    "function",
    "procedure",
    "trigger",
    "sequence",
    "extension",
    "schema",
    "type",
];

/// The index of the first word after the kind of a view (`VIEW` / `MATERIALIZED VIEW`,
/// optionally `RECURSIVE`).
fn sql_view_name_index(words: &[&str], mut index: usize) -> Option<usize> {
    if sql_word_is(words, index, "recursive") {
        index += 1;
    }
    if sql_word_is(words, index, "materialized") {
        index += 1;
    }
    sql_word_is(words, index, "view").then_some(index + 1)
}

fn classify_sql_create(words: &[&str], effects: &mut Vec<SqlEffect>) {
    let is = |index: usize, keyword: &str| sql_word_is(words, index, keyword);
    let mut index = 1;
    if is(index, "or") && is(index + 1, "replace") {
        index += 2;
    }
    if is(index, "index") || (is(index, "unique") && is(index + 1, "index")) {
        return;
    }
    while ["global", "local", "temporary", "temp", "unlogged"]
        .iter()
        .any(|modifier| is(index, modifier))
    {
        index += 1;
    }
    // A new table or view exists afterwards with columns we do not read.
    let name_index = if is(index, "table") {
        Some(index + 1)
    } else {
        sql_view_name_index(words, index)
    };
    if let Some(mut name_index) = name_index {
        if is(name_index, "if") && is(name_index + 1, "not") && is(name_index + 2, "exists") {
            name_index += 3;
        }
        match words
            .get(name_index)
            .and_then(|token| sql_table_name(token))
        {
            Some(name) => taint_names(vec![name], effects),
            None => effects.push(SqlEffect::TaintAll),
        }
        return;
    }
    let object = words.get(index).map(|word| word.to_ascii_lowercase());
    let without_columns = object
        .as_deref()
        .is_some_and(|object| SQL_OBJECTS_WITHOUT_COLUMNS.contains(&object))
        || (is(index, "constraint") && is(index + 1, "trigger"));
    if !without_columns {
        effects.push(SqlEffect::TaintAll);
    }
}

fn classify_sql_drop(words: &[&str], effects: &mut Vec<SqlEffect>) {
    let is = |index: usize, keyword: &str| sql_word_is(words, index, keyword);
    if is(1, "index") {
        return;
    }
    let name_index = if is(1, "table") {
        Some(2)
    } else {
        sql_view_name_index(words, 1)
    };
    let Some(mut index) = name_index else {
        // `CASCADE` also drops what depends on the object, which can be a column.
        let cascade = words
            .iter()
            .any(|word| word.eq_ignore_ascii_case("cascade"));
        let without_columns = words.get(1).is_some_and(|object| {
            SQL_OBJECTS_WITHOUT_COLUMNS.contains(&object.to_ascii_lowercase().as_str())
        });
        if cascade || !without_columns {
            effects.push(SqlEffect::TaintAll);
        }
        return;
    };
    if is(index, "if") && is(index + 1, "exists") {
        index += 2;
    }
    let mut rest: Vec<&str> = words[index.min(words.len())..].to_vec();
    if rest.last().is_some_and(|word| {
        word.eq_ignore_ascii_case("cascade") || word.eq_ignore_ascii_case("restrict")
    }) {
        rest.pop();
    }
    let joined = rest.join(" ");
    let names: Option<Vec<String>> = joined.split(',').map(sql_table_name).collect();
    match names {
        Some(names) if !names.is_empty() => taint_names(names, effects),
        _ => effects.push(SqlEffect::TaintAll),
    }
}

fn classify_sql_alter(words: &[&str], effects: &mut Vec<SqlEffect>) {
    let is = |index: usize, keyword: &str| sql_word_is(words, index, keyword);
    if is(1, "index") || is(1, "sequence") {
        return;
    }
    let name_index = if is(1, "table") {
        Some(2)
    } else {
        sql_view_name_index(words, 1)
    };
    let Some(mut index) = name_index else {
        effects.push(SqlEffect::TaintAll);
        return;
    };
    if is(index, "if") && is(index + 1, "exists") {
        index += 2;
    }
    if is(index, "only") {
        index += 1;
    }
    match words.get(index).and_then(|token| sql_table_name(token)) {
        Some(name) => {
            taint_names(vec![name], effects);
            if words[index + 1..]
                .iter()
                .any(|word| word.eq_ignore_ascii_case("rename"))
            {
                effects.push(SqlEffect::SchemaOpen);
            }
        }
        None => effects.push(SqlEffect::TaintAll),
    }
}

#[derive(Default)]
struct VariableUse {
    read: bool,
    written: bool,
}

struct VariableUseScan<'n> {
    name: &'n str,
    found: VariableUse,
}

impl<'pr> Visit<'pr> for VariableUseScan<'_> {
    fn visit_local_variable_read_node(&mut self, node: &ruby_prism::LocalVariableReadNode<'pr>) {
        if node_name(node.name()) == self.name {
            self.found.read = true;
        }
    }

    fn visit_local_variable_write_node(&mut self, node: &ruby_prism::LocalVariableWriteNode<'pr>) {
        if node_name(node.name()) == self.name {
            self.found.written = true;
        }
        ruby_prism::visit_local_variable_write_node(self, node);
    }

    fn visit_local_variable_operator_write_node(
        &mut self,
        node: &ruby_prism::LocalVariableOperatorWriteNode<'pr>,
    ) {
        if node_name(node.name()) == self.name {
            self.found.written = true;
        }
        ruby_prism::visit_local_variable_operator_write_node(self, node);
    }

    fn visit_local_variable_or_write_node(
        &mut self,
        node: &ruby_prism::LocalVariableOrWriteNode<'pr>,
    ) {
        if node_name(node.name()) == self.name {
            self.found.written = true;
        }
        ruby_prism::visit_local_variable_or_write_node(self, node);
    }

    fn visit_local_variable_and_write_node(
        &mut self,
        node: &ruby_prism::LocalVariableAndWriteNode<'pr>,
    ) {
        if node_name(node.name()) == self.name {
            self.found.written = true;
        }
        ruby_prism::visit_local_variable_and_write_node(self, node);
    }

    fn visit_local_variable_target_node(
        &mut self,
        node: &ruby_prism::LocalVariableTargetNode<'pr>,
    ) {
        if node_name(node.name()) == self.name {
            self.found.written = true;
        }
    }
}

fn variable_use(node: &Node<'_>, name: &str) -> VariableUse {
    let mut scan = VariableUseScan {
        name,
        found: VariableUse::default(),
    };
    scan.visit(node);
    scan.found
}

/// Assignments to one local variable inside a method body.
struct LocalWrites<'pr, 'n> {
    name: &'n str,
    writes: Vec<Node<'pr>>,
    unresolvable: bool,
}

const MUTATING_STRING_METHODS: &[&str] = &["<<", "concat", "prepend", "insert", "replace", "[]="];

impl<'pr> LocalWrites<'pr, '_> {
    fn check_param(&mut self, name: Option<ruby_prism::ConstantId<'pr>>) {
        if name.is_some_and(|name| node_name(name) == self.name) {
            self.unresolvable = true;
        }
    }
}

impl<'pr> Visit<'pr> for LocalWrites<'pr, '_> {
    fn visit_local_variable_write_node(&mut self, node: &ruby_prism::LocalVariableWriteNode<'pr>) {
        if node_name(node.name()) == self.name {
            self.writes.push(node.value());
        }
        ruby_prism::visit_local_variable_write_node(self, node);
    }

    fn visit_local_variable_operator_write_node(
        &mut self,
        node: &ruby_prism::LocalVariableOperatorWriteNode<'pr>,
    ) {
        self.check_param(Some(node.name()));
        ruby_prism::visit_local_variable_operator_write_node(self, node);
    }

    fn visit_local_variable_or_write_node(
        &mut self,
        node: &ruby_prism::LocalVariableOrWriteNode<'pr>,
    ) {
        self.check_param(Some(node.name()));
        ruby_prism::visit_local_variable_or_write_node(self, node);
    }

    fn visit_local_variable_and_write_node(
        &mut self,
        node: &ruby_prism::LocalVariableAndWriteNode<'pr>,
    ) {
        self.check_param(Some(node.name()));
        ruby_prism::visit_local_variable_and_write_node(self, node);
    }

    fn visit_local_variable_target_node(
        &mut self,
        node: &ruby_prism::LocalVariableTargetNode<'pr>,
    ) {
        self.check_param(Some(node.name()));
    }

    fn visit_required_parameter_node(&mut self, node: &ruby_prism::RequiredParameterNode<'pr>) {
        self.check_param(Some(node.name()));
    }

    fn visit_optional_parameter_node(&mut self, node: &ruby_prism::OptionalParameterNode<'pr>) {
        self.check_param(Some(node.name()));
        ruby_prism::visit_optional_parameter_node(self, node);
    }

    fn visit_rest_parameter_node(&mut self, node: &ruby_prism::RestParameterNode<'pr>) {
        self.check_param(node.name());
    }

    fn visit_required_keyword_parameter_node(
        &mut self,
        node: &ruby_prism::RequiredKeywordParameterNode<'pr>,
    ) {
        self.check_param(Some(node.name()));
    }

    fn visit_optional_keyword_parameter_node(
        &mut self,
        node: &ruby_prism::OptionalKeywordParameterNode<'pr>,
    ) {
        self.check_param(Some(node.name()));
        ruby_prism::visit_optional_keyword_parameter_node(self, node);
    }

    fn visit_keyword_rest_parameter_node(
        &mut self,
        node: &ruby_prism::KeywordRestParameterNode<'pr>,
    ) {
        self.check_param(node.name());
    }

    fn visit_block_parameter_node(&mut self, node: &ruby_prism::BlockParameterNode<'pr>) {
        self.check_param(node.name());
    }

    fn visit_block_local_variable_node(&mut self, node: &ruby_prism::BlockLocalVariableNode<'pr>) {
        self.check_param(Some(node.name()));
    }

    fn visit_call_node(&mut self, node: &CallNode<'pr>) {
        if node
            .receiver()
            .is_some_and(|receiver| is_local_read(&receiver, self.name))
        {
            let method = node_name(node.name());
            if MUTATING_STRING_METHODS.contains(&method) || method.ends_with('!') {
                self.unresolvable = true;
            }
        }
        ruby_prism::visit_call_node(self, node);
    }

    fn visit_def_node(&mut self, _node: &DefNode<'pr>) {}

    fn visit_class_node(&mut self, _node: &ClassNode<'pr>) {}

    fn visit_module_node(&mut self, _node: &ruby_prism::ModuleNode<'pr>) {}

    fn visit_singleton_class_node(&mut self, _node: &ruby_prism::SingletonClassNode<'pr>) {}
}

fn scan_local_writes<'pr, 'n>(scope: Scope<'_, 'pr>, name: &'n str) -> LocalWrites<'pr, 'n> {
    let mut scan = LocalWrites {
        name,
        writes: Vec::new(),
        unresolvable: false,
    };
    match scope {
        Scope::Def(def) => {
            if let Some(parameters) = def.parameters() {
                scan.visit(&parameters.as_node());
            }
            if let Some(body) = def.body() {
                scan.visit(&body);
            }
        }
        Scope::Script(statements) => scan.visit(&statements.as_node()),
    }
    scan
}

/// A parameter that the method never reassigns, mutates, or shadows.
fn parameter_is_stable(def: &DefNode<'_>, name: &str) -> bool {
    let mut scan = LocalWrites {
        name,
        writes: Vec::new(),
        unresolvable: false,
    };
    if let Some(parameters) = def.parameters() {
        for optional in parameters.optionals().iter() {
            if let Some(optional) = optional.as_optional_parameter_node() {
                scan.visit(&optional.value());
            }
        }
        for keyword in parameters.keywords().iter() {
            if let Some(keyword) = keyword.as_optional_keyword_parameter_node() {
                scan.visit(&keyword.value());
            }
        }
    }
    if let Some(body) = def.body() {
        scan.visit(&body);
    }
    scan.writes.is_empty() && !scan.unresolvable
}

/// A copy of a literal that a parameter can be bound to.
fn copy_literal<'pr>(node: &Node<'pr>) -> Option<Node<'pr>> {
    if let Some(literal) = node.as_string_node() {
        return Some(literal.as_node());
    }
    if let Some(literal) = node.as_symbol_node() {
        return Some(literal.as_node());
    }
    if let Some(literal) = node.as_true_node() {
        return Some(literal.as_node());
    }
    if let Some(literal) = node.as_false_node() {
        return Some(literal.as_node());
    }
    if let Some(literal) = node.as_nil_node() {
        return Some(literal.as_node());
    }
    if let Some(literal) = node.as_integer_node() {
        return Some(literal.as_node());
    }
    node.as_float_node().map(|literal| literal.as_node())
}

/// A copy of an option value for the shapes option checks look at; other values have no
/// copy and are read as an unknown non-literal.
fn copy_option_value<'pr>(node: &Node<'pr>) -> Option<Node<'pr>> {
    if let Some(value) = copy_literal(node) {
        return Some(value);
    }
    if let Some(value) = node.as_hash_node() {
        return Some(value.as_node());
    }
    if let Some(value) = node.as_array_node() {
        return Some(value.as_node());
    }
    if let Some(value) = node.as_lambda_node() {
        return Some(value.as_node());
    }
    node.as_interpolated_string_node()
        .map(|value| value.as_node())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_ROOT: &str = "/nonexistent-tyda-test-root";

    fn replay(sources: &[&str]) -> Schema {
        replay_with(sources, &GemStatements::all())
    }

    fn replay_with(sources: &[&str], gems: &GemStatements) -> Schema {
        let mut schema = Schema::default();
        let library = Library::empty();
        let mut lookup = FileLookup::new(Path::new(NO_ROOT));
        let path = Path::new(NO_ROOT).join("db/migrate/1_m.rb");
        for source in sources {
            let result = replay_file(
                &path,
                source.as_bytes(),
                &library,
                &mut lookup,
                gems,
                &mut schema,
            );
            assert!(result.is_ok());
        }
        schema
    }

    fn column<'s>(schema: &'s Schema, table: &str, name: &str) -> Option<&'s Column> {
        schema
            .tables
            .get(table)?
            .columns
            .iter()
            .find(|column| column.name == name)
    }

    fn ty(schema: &Schema, table: &str, name: &str) -> Option<Type> {
        column(schema, table, name).map(|column| column.ty.clone())
    }

    fn migration(body: &str) -> String {
        format!("class M < ActiveRecord::Migration[7.1]\n  def change\n{body}\n  end\nend\n")
    }

    const POSTS: &str = "class P < ActiveRecord::Migration[7.1]\n  def change\n    create_table :posts do |t|\n      t.string :title\n      t.string :body\n    end\n  end\nend\n";

    #[test]
    fn migration_files_sort_by_numeric_version() {
        let mut names = vec![
            "20090312194159_z.rb",
            "010_y.rb",
            "002_x.rb",
            "10_a.rb",
            "99999999999999999999999_big.rb",
        ];
        names.sort_by(|a, b| compare_migration_names(a, b));
        assert_eq!(
            names,
            vec![
                "002_x.rb",
                "010_y.rb",
                "10_a.rb",
                "20090312194159_z.rb",
                "99999999999999999999999_big.rb",
            ]
        );
        assert!(is_migration_file_name("001_.rb"));
        assert!(!is_migration_file_name("create_posts.rb"));
        assert!(!is_migration_file_name("001create.rb"));
        assert!(!is_migration_file_name("001_create.rb.bak"));
    }

    #[test]
    fn join_keeps_shared_types_and_widens_differences() {
        let typed = |name: &str, ty: Type| Column {
            name: name.to_string(),
            ty,
            not_null: true,
            has_default: false,
        };
        let a = Table {
            columns: vec![typed("x", Type::String), typed("y", Type::Integer)],
            open: false,
        };
        let b = Table {
            columns: vec![typed("x", Type::String), typed("y", Type::String)],
            open: true,
        };
        let joined = join_table(&a, &b);
        assert_eq!(joined.columns[0], typed("x", Type::String));
        assert_eq!(joined.columns[1].ty, Type::Untyped);
        assert!(joined.open);

        let only_left = Table {
            columns: vec![typed("z", Type::Integer)],
            open: false,
        };
        let joined = join_table(&only_left, &b);
        assert_eq!(joined.columns[0], Column::untyped("z"));

        assert_eq!(join_slot(None, Some(a.clone()), false), Some(a.clone()));
        let from_open = join_slot(None, Some(a.clone()), true).expect("table");
        assert!(from_open.open);
        assert!(from_open.columns.iter().all(|c| c.ty == Type::Untyped));
        assert_eq!(join_slot(Some(a.clone()), None, false), Some(a));
    }

    #[test]
    fn loops_reach_a_fixpoint_and_widen_columns() {
        let schema = replay(&[
            POSTS,
            &migration(
                "    3.times do\n      rename_column :posts, :title, :tmp\n      rename_column :posts, :body, :title\n      rename_column :posts, :tmp, :body\n      change_column :posts, :body, :integer\n    end",
            ),
        ]);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));
        assert_eq!(ty(&schema, "posts", "body"), Some(Type::Untyped));
    }

    #[test]
    fn a_return_makes_the_rest_of_the_method_optional() {
        let schema = replay(&[
            POSTS,
            &migration(
                "    return if ENV['SKIP']\n    change_column :posts, :title, :integer\n    add_column :posts, :flag, :boolean, null: false",
            ),
        ]);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));
        let flag = column(&schema, "posts", "flag").expect("flag");
        assert_eq!(flag.ty, Type::Bool);
        assert!(flag.not_null);
    }

    #[test]
    fn revert_taints_the_tables_it_touches() {
        let schema = replay(&[
            POSTS,
            &migration("    revert do\n      add_column :posts, :title, :integer\n    end"),
        ]);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));
        assert!(schema.tables["posts"].open);
        assert!(!schema.open);
    }

    #[test]
    fn helpers_are_inlined_and_recursion_taints_everything() {
        let source = "class M < ActiveRecord::Migration[7.1]\n  def change\n    helper\n  end\n\n  private def helper\n    add_column :posts, :views, :integer\n  end\nend\n";
        let schema = replay(&[POSTS, source]);
        assert_eq!(ty(&schema, "posts", "views"), Some(Type::Integer));

        let recursive = "class M < ActiveRecord::Migration[7.1]\n  def change\n    again\n  end\n\n  def again\n    again\n  end\nend\n";
        let schema = replay(&[POSTS, recursive]);
        assert!(schema.open);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));

        let ambiguous = "class M < ActiveRecord::Migration[7.1]\n  def change\n    helper\n  end\n  def helper; end\n  def self.helper; end\nend\n";
        let schema = replay(&[POSTS, ambiguous]);
        assert!(schema.open);
    }

    #[test]
    fn entry_point_and_base_class_rules() {
        let no_entry = "class M < ::ActiveRecord::Migration[7.1]\n  def down\n    drop_table :posts\n  end\nend\n";
        let schema = replay(&[POSTS, no_entry]);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::String));

        let custom_base = "class M < Gitlab::Database::Migration[2.1]\nend\n";
        let schema = replay(&[POSTS, custom_base]);
        assert!(schema.open);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));

        let no_class = "add_column :posts, :title, :integer\n";
        let schema = replay(&[POSTS, no_class]);
        assert!(schema.open);
    }

    #[test]
    fn sql_variables_resolve_to_every_assignment() {
        let resolved = migration(
            "    sql = 'UPDATE posts SET title = NULL'\n    sql = 'ALTER TABLE \"public\".\"users\" ADD COLUMN x int' if ENV['X']\n    execute sql",
        );
        let schema = replay(&[POSTS, &resolved]);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::String));
        assert!(schema.tables["users"].open);
        assert!(!schema.open);

        let mutated = migration(
            "    sql = 'UPDATE posts SET a = 1'\n    sql << '; DROP TABLE posts'\n    execute sql",
        );
        let schema = replay(&[POSTS, &mutated]);
        assert!(schema.open);

        let parameter = "class M < ActiveRecord::Migration[7.1]\n  def change\n    run 'x'\n  end\n  def run(sql)\n    execute sql\n  end\nend\n";
        let schema = replay(&[POSTS, parameter]);
        assert!(schema.open);
    }

    #[test]
    fn classify_sql_statements() {
        assert!(classify_sql("UPDATE posts SET a = 1; select 1;  ; DELETE FROM x").is_empty());
        assert!(classify_sql("CREATE UNIQUE INDEX idx ON posts (a); DROP INDEX idx").is_empty());
        assert_eq!(
            classify_sql("ALTER TABLE IF EXISTS ONLY public.posts RENAME TO entries"),
            vec![
                SqlEffect::TaintTables(vec!["posts".to_string()]),
                SqlEffect::SchemaOpen
            ]
        );
        assert_eq!(
            classify_sql("drop table if exists a, `b` cascade"),
            vec![SqlEffect::TaintTables(vec![
                "a".to_string(),
                "b".to_string()
            ])]
        );
        assert_eq!(
            classify_sql("CREATE TEMP TABLE IF NOT EXISTS Tmp(id int)"),
            vec![SqlEffect::TaintTables(vec![
                "tmp".to_string(),
                "Tmp".to_string()
            ])]
        );
        let placeholder = format!("ALTER TABLE {SQL_PLACEHOLDER} ADD x int");
        assert_eq!(classify_sql(&placeholder), vec![SqlEffect::TaintAll]);
        let leading = format!("{SQL_PLACEHOLDER}");
        assert_eq!(classify_sql(&leading), vec![SqlEffect::TaintAll]);
        assert_eq!(
            classify_sql("CREATE POLICY p ON posts USING (true)"),
            vec![SqlEffect::TaintAll]
        );
    }

    #[test]
    fn create_table_block_reading() {
        let schema = replay(&[&migration(
            "    create_table :posts do |t|\n      t.string :a, :b, null: false\n      t.string :tags, array: true\n      t.integer :n, default: some_value\n      t.datetime :c if ENV['X']\n    end",
        )]);
        let posts = &schema.tables["posts"];
        assert!(posts.open);
        assert!(column(&schema, "posts", "a").is_some_and(|c| c.not_null));
        assert!(column(&schema, "posts", "b").is_some_and(|c| c.not_null));
        assert_eq!(
            ty(&schema, "posts", "tags"),
            Some(Type::Array(Some(Box::new(Type::String))))
        );
        assert_eq!(ty(&schema, "posts", "c"), None);
        // `some_value` is an unknown receiver-less call.
        assert!(schema.open);

        let schema = replay(&[&migration(
            "    create_table :posts do\n      string :a\n    end",
        )]);
        assert!(schema.open);
    }

    #[test]
    fn change_column_keeps_flags_unless_given() {
        let schema = replay(&[
            &migration("    create_table :posts do |t|\n      t.string :a, null: false\n    end"),
            &migration(
                "    change_column :posts, :a, :text\n    change_column_default :posts, :a, nil",
            ),
        ]);
        let a = column(&schema, "posts", "a").expect("a");
        assert_eq!(a.ty, Type::String);
        assert!(a.not_null);
        assert!(!a.has_default);
    }

    #[test]
    fn a_computed_table_name_joins_into_tables_that_have_the_column() {
        let schema = replay(&[
            &migration(
                "create_table :posts do |t|\n  t.integer :position, null: false\n  t.string :title\nend\n\
                 create_table :users do |t|\n  t.string :name, default: \"\"\nend",
            ),
            &migration(
                "TABLES.each do |table, column|\n  change_column table, :position, :string\n  \
                 add_column table, :slug, :string\n  change_column_default table, column, 1\nend",
            ),
        ]);
        assert_eq!(ty(&schema, "posts", "position"), Some(Type::Untyped));
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::String));
        // The add cannot be placed, so it only opens every table.
        assert_eq!(ty(&schema, "posts", "slug"), None);
        assert_eq!(ty(&schema, "users", "position"), None);
        assert!(schema.tables["posts"].open && schema.tables["users"].open);
        // A default changed on a computed column: no column keeps its default.
        let name = column(&schema, "users", "name").expect("name");
        assert_eq!(name.ty, Type::String);
        assert!(!name.has_default);
    }

    #[test]
    fn an_optional_statement_cannot_run_on_a_missing_column_or_table() {
        let schema = replay(&[
            &migration("create_table :posts do |t|\n  t.text :comments\nend"),
            &migration(
                "rename_column :posts, :comment, :comments if column_exists?(:posts, :comment)\n\
                 change_column :drafts, :body, :integer if table_exists?(:drafts)",
            ),
        ]);
        assert_eq!(ty(&schema, "posts", "comments"), Some(Type::String));
        assert!(!schema.tables["posts"].open);
        assert!(!schema.tables.contains_key("drafts"));

        // Outside a condition the statement ran, so the table has a column we missed.
        let schema = replay(&[
            &migration("create_table :posts do |t|\n  t.text :comments\nend"),
            &migration("rename_column :posts, :comment, :body"),
        ]);
        assert_eq!(ty(&schema, "posts", "body"), Some(Type::Untyped));
        assert!(schema.tables["posts"].open);
    }

    #[test]
    fn join_table_names_follow_rails() {
        assert_eq!(join_table_name("tags", "posts"), "posts_tags");
        assert_eq!(
            join_table_name("music_records", "music_artists"),
            "music_artists_records"
        );
        assert_eq!(join_table_name("a_", "a_b"), "a__a_b");
    }

    #[test]
    fn rename_table_moves_and_conditional_create_joins() {
        let schema = replay(&[
            POSTS,
            &migration(
                "    rename_table :posts, :articles\n    create_table :articles, if_not_exists: true do |t|\n      t.integer :title\n    end",
            ),
        ]);
        assert!(!schema.tables.contains_key("posts"));
        assert_eq!(ty(&schema, "articles", "title"), Some(Type::Untyped));
        assert_eq!(ty(&schema, "articles", "body"), Some(Type::String));
    }

    fn replay_project(files: &[(&str, &str)], gems: &GemStatements) -> Schema {
        let dir = tempfile::tempdir().expect("tempdir");
        for (path, content) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            std::fs::write(path, content).expect("write");
        }
        let migrations = migration_files(&dir.path().join("db").join("migrate"));
        replay_schema(dir.path(), &migrations, gems)
    }

    const CREATE_TABLES: (&str, &str) = (
        "db/migrate/1_create.rb",
        "class Create < ActiveRecord::Migration[7.1]\n  def change\n    create_table :posts do |t|\n      t.string :title\n      t.integer :size\n    end\n    create_table :users do |t|\n      t.string :name\n    end\n  end\nend\n",
    );

    #[test]
    fn sql_statements_that_cannot_change_columns_are_no_ops() {
        let harmless = [
            "BEGIN; LOCK TABLE posts IN EXCLUSIVE MODE; SELECT setval('posts_id_seq'::regclass, id) FROM posts; COMMIT;",
            "START TRANSACTION; SAVEPOINT a; ROLLBACK TO SAVEPOINT a; RELEASE SAVEPOINT a; END",
            "ALTER INDEX index_a RENAME TO index_b; ALTER SEQUENCE posts_id_seq OWNED BY posts.id",
            "CREATE SEQUENCE s; DROP SEQUENCE IF EXISTS s; CREATE EXTENSION IF NOT EXISTS citext",
            "ANALYZE posts; VACUUM posts; REINDEX INDEX CONCURRENTLY idx; REFRESH MATERIALIZED VIEW CONCURRENTLY v",
            "COMMENT ON COLUMN posts.title IS 'a; b'; GRANT SELECT ON posts TO reader; REVOKE ALL ON posts FROM x",
            "CREATE OR REPLACE FUNCTION f() RETURNS trigger AS $BODY$ BEGIN DROP TABLE posts; RETURN NEW; END; $BODY$ LANGUAGE plpgsql",
            "CREATE TRIGGER t BEFORE INSERT ON posts FOR EACH ROW EXECUTE PROCEDURE f(); DROP TRIGGER IF EXISTS t ON posts; DROP FUNCTION IF EXISTS f()",
            "CREATE FUNCTION g() RETURNS int AS $$ SELECT 1; $$ LANGUAGE sql",
            "UPDATE posts SET title = 'x; DROP TABLE posts' -- a comment; ALTER TABLE posts DROP title\n",
            "/* ALTER TABLE posts DROP title; */ WITH ids AS (SELECT id FROM posts) DELETE FROM posts WHERE id IN (SELECT id FROM ids)",
        ];
        for sql in harmless {
            assert!(classify_sql(sql).is_empty(), "{sql}");
        }
        assert_eq!(
            classify_sql("WITH a AS (SELECT 1) SELECT * INTO copied FROM a"),
            vec![SqlEffect::SchemaOpen]
        );
    }

    #[test]
    fn sql_views_and_cascades() {
        let tables = |names: &[&str]| {
            vec![SqlEffect::TaintTables(
                names.iter().map(|name| name.to_string()).collect(),
            )]
        };
        assert_eq!(
            classify_sql("CREATE OR REPLACE MATERIALIZED VIEW stats AS SELECT 1"),
            tables(&["stats"])
        );
        assert_eq!(
            classify_sql("CREATE VIEW IF NOT EXISTS v AS SELECT 1"),
            tables(&["v"])
        );
        assert_eq!(
            classify_sql("DROP MATERIALIZED VIEW IF EXISTS stats CASCADE"),
            tables(&["stats"])
        );
        assert_eq!(
            classify_sql("ALTER VIEW v RENAME TO w"),
            vec![
                SqlEffect::TaintTables(vec!["v".to_string()]),
                SqlEffect::SchemaOpen
            ]
        );
        for sql in [
            "DO $$ BEGIN EXECUTE 'ALTER TABLE posts DROP title'; END $$",
            "DROP FUNCTION f() CASCADE",
            "DROP TYPE mood CASCADE",
            "DROP POLICY p ON posts",
            "ALTER TYPE mood RENAME TO feeling",
        ] {
            assert_eq!(classify_sql(sql), vec![SqlEffect::TaintAll], "{sql}");
        }
        // A quote that never closes does not hide the statement after it.
        assert_eq!(
            classify_sql("UPDATE a SET b = 'x; ALTER TABLE posts ADD c int"),
            vec![SqlEffect::TaintTables(vec!["posts".to_string()])]
        );
    }

    #[test]
    fn included_module_helpers_run_with_bound_arguments() {
        let helpers = "module Shop\n  module MigrationHelpers\n    include Shop::Columns\n\n    def widen(table, column, type = :bigint, null: true)\n      change_column table, column, type, null: null\n    end\n\n    private\n\n    def touch_index(table_name)\n      add_index table_name, :id\n    end\n  end\nend\n";
        let columns = "module Shop\n  module Columns\n    def add_flag(table, name)\n      add_column table, name, :boolean, null: false, default: false\n    end\n  end\nend\n";
        let migration = "require Rails.root.join('lib', 'shop', 'migration_helpers')\n\nclass Widen < ActiveRecord::Migration[7.1]\n  include Shop::MigrationHelpers\n\n  def up\n    widen :posts, :size\n    widen 'users', :name, :text, null: false\n    touch_index :posts\n    add_flag :posts, :hidden\n  end\nend\n";
        let schema = replay_project(
            &[
                CREATE_TABLES,
                ("lib/shop/migration_helpers.rb", helpers),
                ("app/models/concerns/shop/columns.rb", columns),
                ("db/migrate/2_widen.rb", migration),
            ],
            &GemStatements::all(),
        );
        assert_eq!(ty(&schema, "posts", "size"), Some(Type::Integer));
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::String));
        assert!(!schema.tables["posts"].open);
        let name = column(&schema, "users", "name").expect("name");
        assert_eq!(name.ty, Type::String);
        assert!(name.not_null);
        let hidden = column(&schema, "posts", "hidden").expect("hidden");
        assert_eq!(hidden.ty, Type::Bool);
        assert!(!schema.open);
    }

    #[test]
    fn included_module_lookup_follows_ruby_order() {
        let first = "module First\n  def run_it\n    add_column :posts, :a, :integer\n  end\nend\n";
        let second =
            "module Second\n  def run_it\n    add_column :posts, :a, :string\n  end\nend\n";
        let later_include_wins = "class M < ActiveRecord::Migration[7.1]\n  include First\n  include Second\n  def change\n    run_it\n  end\nend\n";
        let schema = replay_project(
            &[
                CREATE_TABLES,
                ("lib/first.rb", first),
                ("lib/second.rb", second),
                ("db/migrate/2_m.rb", later_include_wins),
            ],
            &GemStatements::all(),
        );
        assert_eq!(ty(&schema, "posts", "a"), Some(Type::String));

        let class_wins = "class M < ActiveRecord::Migration[7.1]\n  include First\n  def change\n    run_it\n  end\n  def run_it\n    add_column :posts, :a, :text\n  end\nend\n";
        let schema = replay_project(
            &[
                CREATE_TABLES,
                ("lib/first.rb", first),
                ("db/migrate/2_m.rb", class_wins),
            ],
            &GemStatements::all(),
        );
        assert_eq!(ty(&schema, "posts", "a"), Some(Type::String));
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::String));

        // `Missing` may define `run_it` too, and it comes first in the lookup.
        let hidden = "class M < ActiveRecord::Migration[7.1]\n  include First\n  include Missing\n  def change\n    run_it\n  end\nend\n";
        let schema = replay_project(
            &[
                CREATE_TABLES,
                ("lib/first.rb", first),
                ("db/migrate/2_m.rb", hidden),
            ],
            &GemStatements::all(),
        );
        assert!(schema.open);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));
    }

    #[test]
    fn modules_are_accepted_only_when_the_file_defines_them() {
        let wrong_name = "module Other\n  def helper\n  end\nend\n";
        let opaque =
            "module Concern\n  included do\n    def helper; end\n  end\n  def helper\n  end\nend\n";
        let migration = |module: &str| {
            format!(
                "class M < ActiveRecord::Migration[7.1]\n  include {module}\n  def change\n    helper\n  end\nend\n"
            )
        };
        for (path, source, module) in [
            ("lib/concern.rb", wrong_name, "Concern"),
            ("lib/concern.rb", opaque, "Concern"),
        ] {
            let schema = replay_project(
                &[
                    CREATE_TABLES,
                    (path, source),
                    ("db/migrate/2_m.rb", migration(module).as_str()),
                ],
                &GemStatements::all(),
            );
            assert!(schema.open, "{source}");
            assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));
        }

        let local = "class M < ActiveRecord::Migration[7.1]\n  module Local\n    def helper\n      add_column :posts, :b, :integer\n    end\n  end\n  include Local\n  def change\n    helper\n  end\nend\n";
        let schema = replay_project(
            &[CREATE_TABLES, ("db/migrate/2_m.rb", local)],
            &GemStatements::all(),
        );
        assert_eq!(ty(&schema, "posts", "b"), Some(Type::Integer));
        assert!(!schema.open);
    }

    #[test]
    fn unbound_parameters_keep_computed_names() {
        let reassigned = "class M < ActiveRecord::Migration[7.1]\n  def change\n    helper :users, :name\n  end\n  def helper(table, column)\n    table = table.to_s + '_archive'\n    change_column table, column, :integer\n  end\nend\n";
        let schema = replay(&[CREATE_TABLES.1, reassigned]);
        // The table is computed, so every table with a `name` column may have changed.
        assert_eq!(ty(&schema, "users", "name"), Some(Type::Untyped));
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::String));

        let splat = "class M < ActiveRecord::Migration[7.1]\n  def change\n    helper(*ARGS)\n  end\n  def helper(table, column)\n    remove_column table, column\n  end\nend\n";
        let schema = replay(&[CREATE_TABLES.1, splat]);
        assert!(schema.tables["posts"].open);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));

        let shadowed = "class M < ActiveRecord::Migration[7.1]\n  def change\n    helper :posts\n  end\n  def helper(table)\n    [:users].each { |table| change_column table, :name, :integer }\n  end\nend\n";
        let schema = replay(&[CREATE_TABLES.1, shadowed]);
        assert_eq!(ty(&schema, "users", "name"), Some(Type::Untyped));

        let sql = "class M < ActiveRecord::Migration[7.1]\n  def change\n    retype 'posts', 'size'\n  end\n  def retype(table, column)\n    execute \"ALTER TABLE #{table} ALTER COLUMN #{column} TYPE bigint\"\n  end\nend\n";
        let schema = replay(&[CREATE_TABLES.1, sql]);
        assert_eq!(ty(&schema, "posts", "size"), Some(Type::Untyped));
        assert_eq!(ty(&schema, "users", "name"), Some(Type::String));
        assert!(!schema.open);
    }

    #[test]
    fn scenic_view_statements_touch_only_their_view() {
        let views = "class V < ActiveRecord::Migration[7.1]\n  def change\n    create_view :stats, materialized: true\n    update_view :posts, version: 2\n    drop_view :users\n  end\nend\n";
        let schema = replay(&[CREATE_TABLES.1, views]);
        assert!(!schema.open);
        assert!(schema.tables["stats"].open);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));
        assert!(!schema.tables.contains_key("users"));

        let schema = replay_with(&[CREATE_TABLES.1, views], &GemStatements::none());
        assert!(schema.open);
        assert_eq!(ty(&schema, "users", "name"), Some(Type::Untyped));
    }

    #[test]
    fn with_options_gives_default_options() {
        let schema = replay(&[&migration(
            "    create_table :posts do |t|\n      t.string :a\n    end\n    with_options null: false do\n      add_column :posts, :b, :string\n      add_column :posts, :c, :string, null: true\n      remove_index :posts, :a, if_exists: true\n    end\n    with_options(array: true) do |o|\n      o.add_column :posts, :d, :string\n      add_column :posts, :e, :string\n    end\n    with_options OPTIONS do\n      add_column :posts, :f, :string\n    end",
        )]);
        assert!(column(&schema, "posts", "b").is_some_and(|b| b.not_null && b.ty == Type::String));
        assert!(column(&schema, "posts", "c").is_some_and(|c| !c.not_null));
        assert_eq!(
            ty(&schema, "posts", "d"),
            Some(Type::Array(Some(Box::new(Type::String))))
        );
        assert_eq!(ty(&schema, "posts", "e"), Some(Type::String));
        let f = column(&schema, "posts", "f").expect("f");
        assert_eq!(f.ty, Type::Untyped);
        assert!(!f.not_null);
        assert_eq!(ty(&schema, "posts", "a"), Some(Type::String));
        assert!(!schema.open);
    }

    #[test]
    fn loaded_scripts_run_with_the_same_rules() {
        let migration = |path: &str| {
            format!(
                "class M < ActiveRecord::Migration[7.1]\n  def up\n    load Rails.root.join('db', 'seeds', '{path}')\n  end\nend\n"
            )
        };
        let seed = "%w(a b).each do |name|\n  Role.find_or_create_by(name: name)\nend\n";
        let ddl = "ActiveRecord::Base.connection.execute('ALTER TABLE posts DROP COLUMN title')\n";
        let unknown = "seed_everything\n";
        let schema = replay_project(
            &[
                CREATE_TABLES,
                ("db/seeds/roles.rb", seed),
                ("db/migrate/2_m.rb", migration("roles.rb").as_str()),
            ],
            &GemStatements::all(),
        );
        assert!(!schema.open);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::String));

        let schema = replay_project(
            &[
                CREATE_TABLES,
                ("db/seeds/ddl.rb", ddl),
                ("db/migrate/2_m.rb", migration("ddl.rb").as_str()),
            ],
            &GemStatements::all(),
        );
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::Untyped));
        assert_eq!(ty(&schema, "users", "name"), Some(Type::String));

        for (files, name) in [
            (vec![("db/seeds/unknown.rb", unknown)], "unknown.rb"),
            (vec![], "missing.rb"),
        ] {
            let source = migration(name);
            let mut files = files;
            files.push(CREATE_TABLES);
            files.push(("db/migrate/2_m.rb", source.as_str()));
            let schema = replay_project(&files, &GemStatements::all());
            assert!(schema.open, "{name}");
            assert_eq!(ty(&schema, "users", "name"), Some(Type::Untyped));
        }
    }

    #[test]
    fn a_splatted_literal_array_passes_its_elements() {
        let schema = replay(&[
            CREATE_TABLES.1,
            &migration("    remove_columns :posts, *%i[title size], type: :string"),
        ]);
        assert!(!schema.tables["posts"].open);
        assert_eq!(ty(&schema, "posts", "title"), None);
        assert_eq!(ty(&schema, "posts", "size"), None);
        assert_eq!(ty(&schema, "users", "name"), Some(Type::String));

        let schema = replay(&[
            CREATE_TABLES.1,
            &migration("    remove_columns :posts, *COLUMNS"),
        ]);
        assert!(schema.open);
    }

    #[test]
    fn process_exits_and_transaction_checks_are_harmless_but_super_is_not() {
        let schema = replay(&[
            CREATE_TABLES.1,
            &migration("    abort 'stop' if transaction_open?\n    exit 1 if ENV['X']"),
        ]);
        assert!(!schema.open);
        assert_eq!(ty(&schema, "posts", "title"), Some(Type::String));

        let schema = replay(&[CREATE_TABLES.1, &migration("    super")]);
        assert!(schema.open);
    }
}
