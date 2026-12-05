//! Rebuilds tables by replaying `db/migrate` when the app has no `db/schema.rb` or
//! `db/structure.sql`. A column type is produced only when the replay is sure; anything
//! it does not understand leaves the affected column, table, or schema `untyped`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use ruby_prism::{BlockNode, CallNode, ClassNode, DefNode, Node, StatementsNode, Visit};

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
    let mut schema = Schema::default();
    for path in migration_files(&root.join("db").join("migrate")) {
        match std::fs::read(&path) {
            Ok(source) => replay_source(&source, &mut schema),
            Err(_) => {
                schema.taint_all();
            }
        }
    }
    schema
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

struct DefEntry<'pr> {
    name: String,
    singleton: bool,
    node: DefNode<'pr>,
}

#[derive(Clone, Copy)]
enum Helper {
    One(usize),
    Ambiguous,
}

fn replay_source(source: &[u8], schema: &mut Schema) {
    let parse_result = ruby_prism::parse(source);
    if parse_result.errors().next().is_some() {
        schema.taint_all();
        return;
    }
    let root = parse_result.node();
    let Some(class) = root
        .as_program_node()
        .and_then(|program| find_migration_class(&program.statements()))
    else {
        schema.taint_all();
        return;
    };

    let base = migration_base(class.superclass());
    let defs = collect_defs(&class);
    let mut helpers: HashMap<String, Helper> = HashMap::new();
    for (index, def) in defs.iter().enumerate() {
        let slot = match helpers.get(&def.name) {
            Some(Helper::One(previous)) if defs[*previous].singleton != def.singleton => {
                Helper::Ambiguous
            }
            Some(Helper::Ambiguous) => Helper::Ambiguous,
            _ => Helper::One(index),
        };
        helpers.insert(def.name.clone(), slot);
    }
    let find = |name: &str, singleton: bool| {
        defs.iter()
            .rposition(|def| def.name == name && def.singleton == singleton)
    };
    let Some(entry) = find("change", false)
        .or_else(|| find("up", false))
        .or_else(|| find("up", true))
    else {
        if matches!(base, MigrationBase::Other) {
            schema.taint_all();
        }
        return;
    };

    let mut walker = Walker {
        schema,
        defs: &defs,
        helpers: &helpers,
        timestamps_not_null: matches!(base, MigrationBase::Migration(Some(version)) if version >= 5.0),
        optional: false,
        jumped: false,
        reverted: false,
        changed: false,
        methods: Vec::new(),
        active_helpers: vec![defs[entry].name.clone()],
    };
    walker.walk_def(&defs[entry].node);
}

fn find_migration_class<'pr>(statements: &StatementsNode<'pr>) -> Option<ClassNode<'pr>> {
    for node in statements.body().iter() {
        if let Some(class) = node.as_class_node() {
            return Some(class);
        }
        if let Some(module) = node.as_module_node()
            && let Some(body) = module.body()
            && let Some(body) = body.as_statements_node()
            && let Some(class) = find_migration_class(&body)
        {
            return Some(class);
        }
    }
    None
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
        collect_def(node, false, &mut defs);
    }
    defs
}

fn collect_def<'pr>(node: Node<'pr>, in_singleton_class: bool, defs: &mut Vec<DefEntry<'pr>>) {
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
        });
    } else if let Some(singleton_class) = node.as_singleton_class_node() {
        if singleton_class.expression().as_self_node().is_none() {
            return;
        }
        if let Some(body) = singleton_class.body()
            && let Some(statements) = body.as_statements_node()
        {
            for node in statements.body().iter() {
                collect_def(node, true, defs);
            }
        }
    } else if let Some(call) = node.as_call_node()
        && call.receiver().is_none()
        && call.block().is_none()
        && matches!(
            call.name().as_slice(),
            b"private" | b"protected" | b"public"
        )
        && let Some(arguments) = call.arguments()
    {
        let mut args = arguments.arguments().iter();
        if let (Some(arg), None) = (args.next(), args.next())
            && arg.as_def_node().is_some()
        {
            collect_def(arg, in_singleton_class, defs);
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
        let mut nodes: Vec<Node<'pr>> = arguments.arguments().iter().collect();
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
    "puts",
    "print",
    "p",
    "pp",
    "warn",
    "raise",
    "fail",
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

struct Walker<'s, 'a, 'pr> {
    schema: &'s mut Schema,
    defs: &'a [DefEntry<'pr>],
    helpers: &'a HashMap<String, Helper>,
    timestamps_not_null: bool,
    /// Inside a region that may run zero or more times.
    optional: bool,
    /// A `return` / `next` / `break` / ... was seen earlier in the current method.
    jumped: bool,
    reverted: bool,
    changed: bool,
    methods: Vec<&'a DefNode<'pr>>,
    active_helpers: Vec<String>,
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
    fn walk_def(&mut self, def: &'a DefNode<'pr>) {
        if let Some(parameters) = def.parameters() {
            self.region(&parameters.as_node());
        }
        let saved = self.jumped;
        self.jumped = false;
        self.methods.push(def);
        if let Some(body) = def.body() {
            self.run_node(&body);
        }
        self.methods.pop();
        self.jumped = saved;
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
        let implicit = is_implicit_receiver(receiver.as_ref());
        let helpers = self.helpers;
        if implicit && let Some(helper) = helpers.get(name).copied() {
            self.inline_helper(name, helper);
            self.region_block(call);
            return;
        }
        if SCHEMA_STATEMENTS.contains(&name) {
            self.schema_statement(name, call);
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
            "up_only" | "say_with_time" | "suppress_messages" | "safety_assured" if implicit => {
                self.run_block_body(call);
            }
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

    fn inline_helper(&mut self, name: &str, helper: Helper) {
        let Helper::One(index) = helper else {
            self.taint_all();
            return;
        };
        if self.active_helpers.iter().any(|active| active == name) {
            self.taint_all();
            return;
        }
        let defs = self.defs;
        self.active_helpers.push(name.to_string());
        self.walk_def(&defs[index].node);
        self.active_helpers.pop();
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

    fn schema_statement(&mut self, name: &str, call: &CallNode<'pr>) {
        let mut args = CallArgs::read(call);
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
        let mut args = CallArgs::read(call);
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
            return Some(vec![interpolated_parts(&interpolated)]);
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
        if let Some(read) = node.as_local_variable_read_node() {
            let name = node_name(read.name()).to_string();
            if resolving.contains(&name) {
                return None;
            }
            let def = self.methods.last().copied()?;
            let scan = scan_local_writes(def, &name);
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

fn interpolated_parts(node: &ruby_prism::InterpolatedStringNode<'_>) -> Vec<SqlPart> {
    let mut parts = Vec::new();
    for part in node.parts().iter() {
        if let Some(string) = part.as_string_node() {
            parts.push(SqlPart::Lit(
                String::from_utf8_lossy(string.unescaped()).into_owned(),
            ));
        } else if let Some(nested) = part.as_interpolated_string_node() {
            parts.extend(interpolated_parts(&nested));
        } else {
            parts.push(SqlPart::Dynamic);
        }
    }
    parts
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
    for piece in text.split(';') {
        let piece = piece.trim();
        if !piece.is_empty() {
            classify_sql_statement(piece, &mut effects);
        }
    }
    effects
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
    let is = |index: usize, keyword: &str| {
        words
            .get(index)
            .is_some_and(|word| word.eq_ignore_ascii_case(keyword))
    };
    let first = words.first().copied().unwrap_or_default();
    let keyword = first.to_ascii_lowercase();
    match keyword.as_str() {
        "insert" | "update" | "delete" | "truncate" | "set" => {}
        "select" => {
            // `SELECT ... INTO new_table` creates a table we do not model.
            if words.iter().any(|word| word.eq_ignore_ascii_case("into")) {
                effects.push(SqlEffect::SchemaOpen);
            }
        }
        "create" => {
            let mut index = 1;
            if is(index, "unique") {
                index += 1;
            }
            if is(index, "index") {
                return;
            }
            index = 1;
            if is(index, "temporary") || is(index, "temp") || is(index, "unlogged") {
                index += 1;
            }
            if !is(index, "table") {
                effects.push(SqlEffect::TaintAll);
                return;
            }
            index += 1;
            if is(index, "if") && is(index + 1, "not") && is(index + 2, "exists") {
                index += 3;
            }
            match words.get(index).and_then(|token| sql_table_name(token)) {
                Some(name) => taint_names(vec![name], effects),
                None => effects.push(SqlEffect::TaintAll),
            }
        }
        "drop" => {
            if is(1, "index") {
                return;
            }
            if !is(1, "table") {
                effects.push(SqlEffect::TaintAll);
                return;
            }
            let mut index = 2;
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
        "alter" => {
            if !is(1, "table") {
                effects.push(SqlEffect::TaintAll);
                return;
            }
            let mut index = 2;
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
        _ => effects.push(SqlEffect::TaintAll),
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

fn scan_local_writes<'pr, 'n>(def: &DefNode<'pr>, name: &'n str) -> LocalWrites<'pr, 'n> {
    let mut scan = LocalWrites {
        name,
        writes: Vec::new(),
        unresolvable: false,
    };
    if let Some(parameters) = def.parameters() {
        scan.visit(&parameters.as_node());
    }
    if let Some(body) = def.body() {
        scan.visit(&body);
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay(sources: &[&str]) -> Schema {
        let mut schema = Schema::default();
        for source in sources {
            replay_source(source.as_bytes(), &mut schema);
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
            classify_sql("CREATE FUNCTION f() RETURNS int"),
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
}
