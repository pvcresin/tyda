use std::fmt;
use std::sync::Arc;

mod splat;
pub use splat::{SplatElements, SplatToA};

pub use crate::sym::Sym;

pub type SharedPath = Arc<str>;
pub type SharedName = Arc<str>;

pub(crate) fn escape_rbs_string_literal(value: &str) -> std::string::String {
    let mut escaped = std::string::String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\u{07}' => escaped.push_str("\\a"),
            '\u{08}' => escaped.push_str("\\b"),
            '\u{0b}' => escaped.push_str("\\v"),
            '\u{0c}' => escaped.push_str("\\f"),
            '\u{1b}' => escaped.push_str("\\e"),
            // RBS reads `\xHH` but not `\uHHHH`, and rejects raw control characters.
            ch if ch.is_ascii_control() => {
                escaped.push_str(&format!("\\x{:02X}", u32::from(ch)));
            }
            _ => escaped.push(ch),
        }
    }
    escaped
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RecordKey {
    Symbol(std::string::String),
    String(std::string::String),
}

impl fmt::Display for RecordKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecordKey::Symbol(name) if is_plain_record_key(name) => write!(f, "{name}:"),
            RecordKey::Symbol(name) => write!(f, ":\"{}\" =>", escape_rbs_string_literal(name)),
            RecordKey::String(name) => write!(f, "\"{}\" =>", escape_rbs_string_literal(name)),
        }
    }
}

/// Whether RBS accepts the symbol as a bare `name:` record key. Other ASCII symbols take the
/// `:"name" =>` form; RBS has no form for non-ASCII symbols, so they stay bare.
const RBS_OPERATOR_NAMES: &[&str] = &[
    "+", "-", "*", "/", "%", "**", "==", "===", "!=", "=~", "!~", "<", ">", "<=", ">=", "<=>",
    "<<", ">>", "!", "~", "+@", "-@", "[]", "[]=", "&", "|", "^", "`",
];

fn is_rbs_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_' || !first.is_ascii())
        && chars.all(|ch| ch.is_alphanumeric() || ch == '_' || !ch.is_ascii())
}

/// The method name as RBS can read it: names that are neither an identifier with an optional
/// `?` / `!` / `=` nor an operator (`define_method("a-b")`) are quoted with backticks.
pub fn rbs_method_name(name: &str) -> std::borrow::Cow<'_, str> {
    let body = name.strip_suffix(['?', '!', '=']).unwrap_or(name);
    if RBS_OPERATOR_NAMES.contains(&name) || is_rbs_identifier(body) || name.contains('`') {
        std::borrow::Cow::Borrowed(name)
    } else {
        std::borrow::Cow::Owned(format!("`{name}`"))
    }
}

/// Whether `name` can follow a positional parameter type; RBS has no syntax for `x?`.
pub fn is_rbs_param_name(name: &str) -> bool {
    is_rbs_identifier(name)
}

/// Whether RBS reads `:name` as this symbol; any other symbol needs the quoted `:"name"` form.
fn is_plain_rbs_symbol(name: &str) -> bool {
    if RBS_OPERATOR_NAMES.contains(&name) {
        return true;
    }
    let ident = name
        .strip_prefix("@@")
        .or_else(|| name.strip_prefix(['@', '$']))
        .unwrap_or(name);
    let is_variable = ident.len() != name.len();
    let body = if is_variable {
        ident
    } else {
        ident.strip_suffix(['?', '!', '=']).unwrap_or(ident)
    };
    is_rbs_identifier(body)
}

fn is_plain_record_key(name: &str) -> bool {
    if !name.is_ascii() {
        return true;
    }
    let body = name.strip_suffix(['?', '!']).unwrap_or(name);
    let mut bytes = body.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RecordField {
    pub key: RecordKey,
    pub value: Type,
    pub optional: bool,
}

impl fmt::Display for RecordField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.optional {
            f.write_str("?")?;
        }
        write!(f, "{} {}", self.key, self.value)
    }
}

#[derive(Debug, Clone)]
pub enum Type {
    Integer,
    Float,
    String,
    Symbol,
    Bool,
    True,
    False,
    Nil,
    Untyped,
    Todo,
    Void,
    Top,
    Bot,
    Intersection(Vec<Type>),
    LiteralInteger(i64),
    LiteralFloat(std::string::String),
    LiteralString(std::string::String),
    LiteralSymbol(Sym),
    Array(Option<Box<Type>>),
    Hash(Option<Box<Type>>, Option<Box<Type>>),
    Record(Vec<RecordField>),
    Union(Vec<Type>),
    Class(Sym),
    Singleton(Sym),
    ParamRef(usize),
    KeywordParamRef(Sym),
    IvarRef(Sym),
    // A read with no method-local flow value resolves to the program-wide global type (so `def f = $g` doesn't depend on definition order).
    GlobalVariableRef(Sym),
    MethodReturnRef(Sym, Sym),
    BlockReturnRef,
    PatternIndexRef(Box<Type>, usize),
    PatternRestRef(Box<Type>),
    // Trailing destructure slot: index 0 is the last element.
    PatternTrailingRef(Box<Type>, usize),
    // What the call (a reference to a method not known yet) gives its block. `true` is the
    // value a block with several parameters destructures; `false` is the first value.
    BlockYieldRef(Box<Type>, bool),
    // `RecordKey` is 32B inline, so the key is boxed.
    PatternKeyRef(Box<Type>, Box<RecordKey>),
    PatternKeyRestRef(Box<Type>, Box<[RecordKey]>),
    ReceiverMethodRef(Box<Type>, Sym),
    // A call with a literal block whose callee is not known yet, and the value of that block.
    // The callee's block return reads this block, not the blocks of the other calls.
    BlockCallRef(Box<Type>, Box<Type>),
    // `receiver&.…` on a receiver not known yet, then the call's result. The result names the
    // non-nil receiver as `SafeNavigationReceiver` instead of holding a copy of it, so a chain
    // of safe navigations stays linear in its length.
    DeferredSafeNavigation(Box<Type>, Box<Type>),
    SafeNavigationReceiver,
    SelfType,
    // At a call site this resolves to the receiver; when rendering a declaration, it resolves to an instance of the owner.
    InstanceType,
    Proc(Box<ProcType>),
    Tuple(Vec<Type>),
    TruthyProjection(Box<Type>),
    FalsyProjection(Box<Type>),
    NonNilProjection(Box<Type>),
    // The current value `a.b ||= v` keeps, from a reader not known yet: the reader's truthy part
    // once it resolves, and nothing when it stays unknown.
    OrWriteReader(Box<Type>),
    // The element type of `[*a, *b, ...]` over the parts of the inner `Tuple`, waiting for a part known only later.
    SplatRef(Box<Type>),
    // `args` is stored as `Box<[Type]>` rather than `Vec` for a narrower slot.
    Generic { base: Sym, args: Box<[Type]> },
}

impl RecordKey {
    pub(crate) fn deep_extra_bytes(&self) -> usize {
        match self {
            RecordKey::Symbol(s) | RecordKey::String(s) => s.capacity(),
        }
    }
}

impl Type {
    /// The method name of the call that stands for `self.class` on an instance of a module.
    /// No class defines it, so only the passes that know the classes mixing the module in
    /// answer the call.
    pub(crate) const MODULE_SELF_CLASS: &'static str = "__tyda_module_self_class__";

    /// `self.class` in an instance method of `module`: the class of the object running the
    /// method, which is some class that mixes the module in.
    pub(crate) fn module_self_class(module: Sym) -> Type {
        Type::ReceiverMethodRef(
            Box::new(Type::Class(module)),
            Sym::new(Self::MODULE_SELF_CLASS),
        )
    }

    /// The module, when this is `Type::module_self_class` of one.
    pub(crate) fn module_self_class_owner(&self) -> Option<Sym> {
        match self {
            Type::ReceiverMethodRef(receiver, method)
                if method.as_str() == Self::MODULE_SELF_CLASS =>
            {
                match receiver.as_ref() {
                    Type::Class(module) => Some(*module),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub fn proc(
        params: Vec<Type>,
        return_type: Type,
        exact_params: bool,
        literal: Option<ProcLiteralId>,
    ) -> Type {
        Type::Proc(Box::new(ProcType {
            params,
            return_type,
            kind: CallableKind::Proc,
            exact_params,
            literal,
        }))
    }

    /// Whether a block parameter still waiting for its definition is part of the type.
    pub(crate) fn contains_block_yield_ref(&self) -> bool {
        if matches!(self, Type::BlockYieldRef(..)) {
            return true;
        }
        let mut found = false;
        self.for_each_part(&mut |part| found = found || part.contains_block_yield_ref());
        found
    }

    /// Calls `f` with each reference to a block value in the type, outermost first.
    pub(crate) fn for_each_block_yield_ref(&self, f: &mut impl FnMut(&Type)) {
        if matches!(self, Type::BlockYieldRef(..)) {
            f(self);
        }
        self.for_each_part(&mut |part| part.for_each_block_yield_ref(f));
    }

    /// A reference to what `call` gives its block, with `f` applied to the receiver of the
    /// call.
    pub(crate) fn block_yield_with_receiver(
        call: &Type,
        spread: bool,
        f: impl FnOnce(&Type) -> Type,
    ) -> Type {
        let call = match call {
            Type::ReceiverMethodRef(receiver, method) => {
                Type::ReceiverMethodRef(Box::new(f(receiver)), *method)
            }
            other => other.clone(),
        };
        Type::BlockYieldRef(Box::new(call), spread)
    }

    /// The type with `f` applied to each direct part of a tuple, intersection, generic,
    /// hash or record; other types stay as they are.
    pub fn map_children(&self, mut f: impl FnMut(&Type) -> Type) -> Type {
        match self {
            Type::Tuple(parts) => Type::Tuple(parts.iter().map(&mut f).collect()),
            Type::Intersection(parts) => Type::Intersection(parts.iter().map(&mut f).collect()),
            Type::Generic { base, args } => Type::Generic {
                base: *base,
                args: args.iter().map(&mut f).collect(),
            },
            Type::Hash(key, value) => Type::Hash(
                key.as_deref().map(|key| Box::new(f(key))),
                value.as_deref().map(|value| Box::new(f(value))),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: f(&field.value),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// The same callable as another kind; other types stay as they are.
    pub fn with_callable_kind(self, kind: CallableKind) -> Type {
        match self {
            Type::Proc(mut proc_type) => {
                proc_type.kind = kind;
                Type::Proc(proc_type)
            }
            other => other,
        }
    }

    /// A proc whose parameter types are unknown.
    pub fn proc_untyped_params(
        return_type: Type,
        param_count: usize,
        exact_params: bool,
        literal: Option<ProcLiteralId>,
    ) -> Type {
        Type::proc(
            vec![Type::Untyped; param_count],
            return_type,
            exact_params,
            literal,
        )
    }

    pub fn deep_extra_bytes(&self) -> usize {
        const SLOT: usize = std::mem::size_of::<Type>();
        fn vec_bytes(types: &[Type]) -> usize {
            std::mem::size_of_val(types) + types.iter().map(Type::deep_extra_bytes).sum::<usize>()
        }
        fn boxed(ty: &Option<Box<Type>>) -> usize {
            ty.as_ref()
                .map(|t| std::mem::size_of::<Type>() + t.deep_extra_bytes())
                .unwrap_or(0)
        }
        match self {
            Type::Intersection(args) | Type::Union(args) | Type::Tuple(args) => vec_bytes(args),
            Type::Generic { args, .. } => vec_bytes(args),
            Type::LiteralFloat(s) | Type::LiteralString(s) => s.capacity(),
            Type::Array(elem) => boxed(elem),
            Type::Hash(k, v) => boxed(k) + boxed(v),
            Type::Record(fields) => {
                fields.len() * std::mem::size_of::<RecordField>()
                    + fields
                        .iter()
                        .map(|f| f.key.deep_extra_bytes() + f.value.deep_extra_bytes())
                        .sum::<usize>()
            }
            Type::PatternIndexRef(subject, _)
            | Type::PatternRestRef(subject)
            | Type::PatternTrailingRef(subject, _)
            | Type::BlockYieldRef(subject, _) => SLOT + subject.deep_extra_bytes(),
            Type::PatternKeyRef(subject, key) => {
                SLOT + subject.deep_extra_bytes()
                    + std::mem::size_of::<RecordKey>()
                    + key.deep_extra_bytes()
            }
            Type::PatternKeyRestRef(subject, keys) => {
                SLOT + subject.deep_extra_bytes()
                    + keys.len() * std::mem::size_of::<RecordKey>()
                    + keys.iter().map(RecordKey::deep_extra_bytes).sum::<usize>()
            }
            Type::ReceiverMethodRef(receiver, _) => SLOT + receiver.deep_extra_bytes(),
            Type::BlockCallRef(receiver, result)
            | Type::DeferredSafeNavigation(receiver, result) => {
                SLOT + receiver.deep_extra_bytes() + result.deep_extra_bytes()
            }
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner)
            | Type::SplatRef(inner) => SLOT + inner.deep_extra_bytes(),
            Type::Proc(proc_type) => {
                std::mem::size_of::<ProcType>()
                    + vec_bytes(&proc_type.params)
                    + proc_type.return_type.deep_extra_bytes()
            }
            _ => 0,
        }
    }

    pub(crate) fn project_truthy(ty: &Type) -> Option<Type> {
        match ty {
            Type::Nil | Type::False | Type::Void | Type::Bot => None,
            Type::Bool => Some(Type::True),
            Type::Untyped | Type::Todo | Type::Top => Some(ty.clone()),
            Type::Union(parts) => {
                let projected: Vec<Type> = parts.iter().filter_map(Self::project_truthy).collect();
                match projected.len() {
                    0 => None,
                    1 => projected.into_iter().next(),
                    _ => Some(Type::from_type_vec_preserve_untyped(projected)),
                }
            }
            Type::MethodReturnRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::BlockCallRef(..)
            | Type::SafeNavigationReceiver
            | Type::ParamRef(..)
            | Type::KeywordParamRef(..)
            | Type::BlockReturnRef
            | Type::PatternIndexRef(..)
            | Type::PatternRestRef(..)
            | Type::PatternTrailingRef(..)
            | Type::BlockYieldRef(..)
            | Type::PatternKeyRef(..)
            | Type::PatternKeyRestRef(..)
            | Type::IvarRef(..)
            | Type::GlobalVariableRef(..)
            | Type::NonNilProjection(..) => Some(Type::TruthyProjection(Box::new(ty.clone()))),
            Type::TruthyProjection(_) => Some(ty.clone()),
            Type::FalsyProjection(_) => None,
            _ => Some(ty.clone()),
        }
    }

    pub(crate) fn project_falsy(ty: &Type) -> Option<Type> {
        match ty {
            Type::Nil => Some(Type::Nil),
            Type::False => Some(Type::False),
            Type::Bool => Some(Type::False),
            Type::Untyped | Type::Todo | Type::Top => Some(ty.clone()),
            Type::Union(parts) => {
                let projected: Vec<Type> = parts.iter().filter_map(Self::project_falsy).collect();
                match projected.len() {
                    0 => None,
                    1 => projected.into_iter().next(),
                    _ => Some(Type::from_type_vec_preserve_untyped(projected)),
                }
            }
            Type::MethodReturnRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::BlockCallRef(..)
            | Type::SafeNavigationReceiver
            | Type::ParamRef(..)
            | Type::KeywordParamRef(..)
            | Type::IvarRef(..)
            | Type::GlobalVariableRef(..)
            | Type::NonNilProjection(..) => Some(Type::FalsyProjection(Box::new(ty.clone()))),
            Type::TruthyProjection(_) => None,
            Type::FalsyProjection(_) => Some(ty.clone()),
            _ => None,
        }
    }

    pub(crate) fn project_non_nil(ty: &Type) -> Type {
        match ty {
            Type::Nil => Type::Bot,
            Type::Union(parts) => {
                let projected: Vec<Type> = parts
                    .iter()
                    .filter(|part| **part != Type::Nil)
                    .map(Self::project_non_nil)
                    .collect();
                match projected.len() {
                    0 => Type::Bot,
                    1 => projected.into_iter().next().unwrap(),
                    _ => Type::from_type_vec_preserve_untyped(projected),
                }
            }
            Type::MethodReturnRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::BlockCallRef(..)
            | Type::SafeNavigationReceiver
            | Type::ParamRef(..)
            | Type::KeywordParamRef(..)
            | Type::BlockReturnRef
            | Type::PatternIndexRef(..)
            | Type::PatternRestRef(..)
            | Type::PatternTrailingRef(..)
            | Type::BlockYieldRef(..)
            | Type::PatternKeyRef(..)
            | Type::PatternKeyRestRef(..)
            | Type::IvarRef(..)
            | Type::GlobalVariableRef(..)
            | Type::FalsyProjection(..) => Type::NonNilProjection(Box::new(ty.clone())),
            Type::TruthyProjection(..) | Type::NonNilProjection(..) => ty.clone(),
            _ => ty.clone(),
        }
    }

    /// What an `OrWriteReader` adds once its reader resolved to `resolved`: the truthy part of a
    /// known reader, the reader again while it still waits, and nothing for an unknown one.
    pub(crate) fn project_or_write_reader(resolved: &Type) -> Option<Type> {
        if Self::contains_deferred_receiver_ref(resolved) {
            return Some(Type::OrWriteReader(Box::new(resolved.clone())));
        }
        Self::project_truthy(resolved)
            .filter(|projected| !matches!(projected, Type::Untyped | Type::Todo | Type::Top))
    }

    /// `project_or_write_reader` where the reader no longer resolves further, as when rendering:
    /// a reader still waiting is as unknown as an `untyped` one.
    pub(crate) fn settle_or_write_reader(resolved: &Type) -> Option<Type> {
        Self::project_or_write_reader(resolved)
            .filter(|projected| !matches!(projected, Type::OrWriteReader(_)))
    }

    pub(crate) fn contains_deferred_receiver_ref(ty: &Type) -> bool {
        match ty {
            Type::ParamRef(_)
            | Type::KeywordParamRef(_)
            | Type::MethodReturnRef(..)
            | Type::ReceiverMethodRef(..)
            | Type::DeferredSafeNavigation(..)
            | Type::BlockCallRef(..)
            | Type::SafeNavigationReceiver
            | Type::BlockReturnRef
            | Type::IvarRef(_)
            | Type::GlobalVariableRef(_)
            | Type::SplatRef(_) => true,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::contains_deferred_receiver_ref)
            }
            Type::TruthyProjection(subject)
            | Type::FalsyProjection(subject)
            | Type::NonNilProjection(subject)
            | Type::OrWriteReader(subject) => Self::contains_deferred_receiver_ref(subject),
            _ => false,
        }
    }

    pub(crate) fn receiver_type_may_be_unknown(ty: &Type) -> bool {
        match ty {
            Type::Untyped | Type::Todo | Type::Top => true,
            Type::Union(parts) | Type::Intersection(parts) => {
                parts.iter().any(Self::receiver_type_may_be_unknown)
            }
            _ => false,
        }
    }

    fn union_members(&self) -> Vec<&Type> {
        match self {
            Type::Union(parts) => parts.iter().collect(),
            other => vec![other],
        }
    }

    pub(crate) fn contains_nil(ty: &Type) -> bool {
        match ty {
            Type::Nil => true,
            Type::Union(parts) => parts.iter().any(Self::contains_nil),
            _ => false,
        }
    }

    /// `receiver&.…` on a receiver that is not known yet, from the result inferred for it.
    pub(crate) fn deferred_safe_navigation(receiver: Type, result: Type) -> Type {
        let result = result
            .rewrite(&|part| (part == &receiver).then_some(Type::SafeNavigationReceiver))
            .unwrap_or(result);
        Type::DeferredSafeNavigation(Box::new(receiver), Box::new(result))
    }

    /// `receiver&.…` with `resolve` applied: kept while the receiver stays unknown, else `nil`
    /// for a nil receiver and otherwise the result on the non-nil receiver.
    pub(crate) fn resolve_safe_navigation(
        receiver: &Type,
        result: &Type,
        mut resolve: impl FnMut(&Type) -> Type,
    ) -> Type {
        let receiver = resolve(receiver);
        if Self::contains_deferred_receiver_ref(&receiver) {
            let result = result.resolve_receiver_free_parts(&mut resolve);
            return Type::DeferredSafeNavigation(Box::new(receiver), Box::new(result));
        }
        if receiver == Type::Nil {
            return Type::Nil;
        }
        let non_nil = Self::project_non_nil(&receiver);
        let result = resolve(&result.with_safe_navigation_receiver(&non_nil));
        if Self::receiver_type_may_be_unknown(&receiver) || Self::contains_nil(&receiver) {
            if result == Type::Untyped {
                Type::Untyped
            } else {
                Type::from_type_vec_preserve_untyped(vec![result, Type::Nil])
            }
        } else {
            result
        }
    }

    /// The result of a deferred safe navigation with `receiver` written back in.
    pub(crate) fn with_safe_navigation_receiver(&self, receiver: &Type) -> Type {
        self.rewrite(&|part| matches!(part, Type::SafeNavigationReceiver).then(|| receiver.clone()))
            .unwrap_or_else(|| self.clone())
    }

    /// The methods this result of a deferred safe navigation calls on the receiver itself.
    pub(crate) fn for_each_safe_navigation_call(&self, f: &mut dyn FnMut(Sym)) {
        match self {
            Type::ReceiverMethodRef(receiver, method)
                if matches!(**receiver, Type::SafeNavigationReceiver) =>
            {
                f(*method);
            }
            Type::DeferredSafeNavigation(receiver, _) => receiver.for_each_safe_navigation_call(f),
            _ => self.for_each_part(&mut |part| part.for_each_safe_navigation_call(f)),
        }
    }

    /// Whether this result of a deferred safe navigation names the receiver.
    fn names_safe_navigation_receiver(&self) -> bool {
        match self {
            Type::SafeNavigationReceiver => true,
            // The result of a nested safe navigation names that navigation's own receiver.
            Type::DeferredSafeNavigation(receiver, _) => receiver.names_safe_navigation_receiver(),
            _ => {
                let mut found = false;
                self.for_each_part(&mut |part| {
                    found = found || part.names_safe_navigation_receiver();
                });
                found
            }
        }
    }

    /// `resolve` applied to the parts that do not name the receiver of the safe navigation;
    /// a part that names it can only be resolved once the receiver is known.
    fn resolve_receiver_free_parts(&self, resolve: &mut dyn FnMut(&Type) -> Type) -> Type {
        if !self.names_safe_navigation_receiver() {
            return resolve(self);
        }
        match self {
            Type::DeferredSafeNavigation(receiver, result) => Type::DeferredSafeNavigation(
                Box::new(receiver.resolve_receiver_free_parts(resolve)),
                Box::new(result.resolve_receiver_free_parts(resolve)),
            ),
            _ => self.map_parts(&mut |part| part.resolve_receiver_free_parts(resolve)),
        }
    }

    /// The type with each part `replace` answers swapped for the answer, or `None` when it
    /// answers nowhere. Only the way to an answer is rebuilt, so other unions keep their shape.
    fn rewrite(&self, replace: &dyn Fn(&Type) -> Option<Type>) -> Option<Type> {
        if let Some(replaced) = replace(self) {
            return Some(replaced);
        }
        match self {
            // The result of a nested safe navigation names that navigation's own receiver.
            Type::DeferredSafeNavigation(receiver, result) => receiver
                .rewrite(replace)
                .map(|receiver| Type::DeferredSafeNavigation(Box::new(receiver), result.clone())),
            _ => {
                let mut parts = Vec::new();
                self.for_each_part(&mut |part| parts.push(part.rewrite(replace)));
                if parts.iter().all(Option::is_none) {
                    return None;
                }
                // `map_parts` visits the parts in the order of `for_each_part`.
                let mut parts = parts.into_iter();
                Some(
                    self.map_parts(&mut |part| {
                        parts.next().flatten().unwrap_or_else(|| part.clone())
                    }),
                )
            }
        }
    }

    fn for_each_part<'a>(&'a self, f: &mut dyn FnMut(&'a Type)) {
        match self {
            Type::Array(Some(inner))
            | Type::PatternIndexRef(inner, _)
            | Type::PatternRestRef(inner)
            | Type::PatternTrailingRef(inner, _)
            | Type::BlockYieldRef(inner, _)
            | Type::PatternKeyRef(inner, _)
            | Type::PatternKeyRestRef(inner, _)
            | Type::ReceiverMethodRef(inner, _)
            | Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner)
            | Type::SplatRef(inner) => f(inner),
            Type::Hash(key, value) => {
                for inner in [key, value].into_iter().flatten() {
                    f(inner);
                }
            }
            Type::Record(fields) => fields.iter().for_each(|field| f(&field.value)),
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().for_each(f);
            }
            Type::Generic { args, .. } => args.iter().for_each(f),
            Type::Proc(proc_type) => {
                proc_type.params.iter().for_each(&mut *f);
                f(&proc_type.return_type);
            }
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                f(receiver);
                f(result);
            }
            _ => {}
        }
    }

    /// The type rebuilt with `f` applied to each direct part.
    pub(crate) fn map_parts(&self, f: &mut dyn FnMut(&Type) -> Type) -> Type {
        let mut boxed = |inner: &Type| Box::new(f(inner));
        match self {
            Type::Array(Some(inner)) => Type::Array(Some(boxed(inner))),
            Type::PatternIndexRef(inner, index) => Type::PatternIndexRef(boxed(inner), *index),
            Type::PatternRestRef(inner) => Type::PatternRestRef(boxed(inner)),
            Type::PatternTrailingRef(inner, index) => {
                Type::PatternTrailingRef(boxed(inner), *index)
            }
            Type::BlockYieldRef(inner, spread) => Type::BlockYieldRef(boxed(inner), *spread),
            Type::PatternKeyRef(inner, key) => Type::PatternKeyRef(boxed(inner), key.clone()),
            Type::PatternKeyRestRef(inner, keys) => {
                Type::PatternKeyRestRef(boxed(inner), keys.clone())
            }
            Type::ReceiverMethodRef(inner, method) => {
                Type::ReceiverMethodRef(boxed(inner), *method)
            }
            Type::TruthyProjection(inner) => Type::TruthyProjection(boxed(inner)),
            Type::FalsyProjection(inner) => Type::FalsyProjection(boxed(inner)),
            Type::NonNilProjection(inner) => Type::NonNilProjection(boxed(inner)),
            Type::OrWriteReader(inner) => Type::OrWriteReader(boxed(inner)),
            Type::SplatRef(inner) => Type::SplatRef(boxed(inner)),
            Type::Union(parts) => {
                Type::from_type_vec_preserve_untyped(parts.iter().map(f).collect())
            }
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(f))),
            Type::DeferredSafeNavigation(receiver, result) => {
                Type::DeferredSafeNavigation(boxed(receiver), boxed(result))
            }
            Type::BlockCallRef(call, block) => Type::BlockCallRef(boxed(call), boxed(block)),
            _ => self.map_children(f),
        }
    }
}

impl PartialEq for Type {
    fn eq(&self, other: &Self) -> bool {
        // Same address returns true without a structural walk (shared via clone); the direct match here is lighter than going through cmp_inner (`Type::eq` is a hot path).
        if std::ptr::eq(self as *const Type, other as *const Type) {
            return true;
        }
        match (self, other) {
            (Type::Integer, Type::Integer)
            | (Type::Float, Type::Float)
            | (Type::String, Type::String)
            | (Type::Symbol, Type::Symbol)
            | (Type::Bool, Type::Bool)
            | (Type::True, Type::True)
            | (Type::False, Type::False)
            | (Type::Nil, Type::Nil)
            | (Type::Untyped, Type::Untyped)
            | (Type::Todo, Type::Todo)
            | (Type::Void, Type::Void)
            | (Type::Top, Type::Top)
            | (Type::Bot, Type::Bot)
            | (Type::BlockReturnRef, Type::BlockReturnRef)
            | (Type::SafeNavigationReceiver, Type::SafeNavigationReceiver)
            | (Type::SelfType, Type::SelfType)
            | (Type::InstanceType, Type::InstanceType) => true,
            (Type::LiteralInteger(a), Type::LiteralInteger(b)) => a == b,
            (Type::LiteralFloat(a), Type::LiteralFloat(b))
            | (Type::LiteralString(a), Type::LiteralString(b)) => a == b,
            (Type::LiteralSymbol(a), Type::LiteralSymbol(b)) => a == b,
            (Type::Class(a), Type::Class(b))
            | (Type::Singleton(a), Type::Singleton(b))
            | (Type::KeywordParamRef(a), Type::KeywordParamRef(b))
            | (Type::IvarRef(a), Type::IvarRef(b))
            | (Type::GlobalVariableRef(a), Type::GlobalVariableRef(b)) => a == b,
            (Type::ParamRef(a), Type::ParamRef(b)) => a == b,
            (Type::MethodReturnRef(c1, m1), Type::MethodReturnRef(c2, m2)) => c1 == c2 && m1 == m2,
            (Type::Array(a), Type::Array(b)) => a == b,
            (Type::Hash(k1, v1), Type::Hash(k2, v2)) => k1 == k2 && v1 == v2,
            (Type::Record(a), Type::Record(b)) => a == b,
            (Type::Union(a), Type::Union(b))
            | (Type::Intersection(a), Type::Intersection(b))
            | (Type::Tuple(a), Type::Tuple(b)) => a == b,
            (Type::PatternIndexRef(t1, i1), Type::PatternIndexRef(t2, i2)) => t1 == t2 && i1 == i2,
            (Type::PatternRestRef(t1), Type::PatternRestRef(t2)) => t1 == t2,
            (Type::PatternTrailingRef(t1, i1), Type::PatternTrailingRef(t2, i2)) => {
                t1 == t2 && i1 == i2
            }
            (Type::BlockYieldRef(t1, s1), Type::BlockYieldRef(t2, s2)) => t1 == t2 && s1 == s2,
            (Type::PatternKeyRef(t1, k1), Type::PatternKeyRef(t2, k2)) => t1 == t2 && k1 == k2,
            (Type::PatternKeyRestRef(t1, k1), Type::PatternKeyRestRef(t2, k2)) => {
                t1 == t2 && k1 == k2
            }
            (Type::ReceiverMethodRef(t1, m1), Type::ReceiverMethodRef(t2, m2)) => {
                t1 == t2 && m1 == m2
            }
            (Type::DeferredSafeNavigation(r1, v1), Type::DeferredSafeNavigation(r2, v2))
            | (Type::BlockCallRef(r1, v1), Type::BlockCallRef(r2, v2)) => r1 == r2 && v1 == v2,
            (Type::TruthyProjection(t1), Type::TruthyProjection(t2))
            | (Type::FalsyProjection(t1), Type::FalsyProjection(t2))
            | (Type::NonNilProjection(t1), Type::NonNilProjection(t2))
            | (Type::OrWriteReader(t1), Type::OrWriteReader(t2))
            | (Type::SplatRef(t1), Type::SplatRef(t2)) => t1 == t2,
            (Type::Proc(a), Type::Proc(b)) => a == b,
            (Type::Generic { base: b1, args: a1 }, Type::Generic { base: b2, args: a2 }) => {
                b1 == b2 && a1 == a2
            }
            _ => false,
        }
    }
}

impl Eq for Type {}

impl std::hash::Hash for Type {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.discriminant().hash(state);
        match self {
            Type::LiteralInteger(v) => v.hash(state),
            Type::LiteralFloat(v) | Type::LiteralString(v) => v.hash(state),
            Type::LiteralSymbol(v) => v.hash(state),
            Type::Array(inner) => inner.hash(state),
            Type::Hash(k, v) => {
                k.hash(state);
                v.hash(state);
            }
            Type::Record(fields) => fields.hash(state),
            Type::Union(types) => types.hash(state),
            Type::Class(name)
            | Type::Singleton(name)
            | Type::KeywordParamRef(name)
            | Type::IvarRef(name)
            | Type::GlobalVariableRef(name) => name.hash(state),
            Type::ParamRef(idx) => idx.hash(state),
            Type::MethodReturnRef(c, m) => {
                c.hash(state);
                m.hash(state);
            }
            Type::BlockReturnRef => {}
            Type::PatternIndexRef(ty, idx) => {
                ty.hash(state);
                idx.hash(state);
            }
            Type::PatternRestRef(ty) => ty.hash(state),
            Type::PatternTrailingRef(ty, idx) => {
                ty.hash(state);
                idx.hash(state);
            }
            Type::BlockYieldRef(ty, spread) => {
                ty.hash(state);
                spread.hash(state);
            }
            Type::PatternKeyRef(ty, key) => {
                ty.hash(state);
                key.hash(state);
            }
            Type::PatternKeyRestRef(ty, keys) => {
                ty.hash(state);
                keys.hash(state);
            }
            Type::ReceiverMethodRef(t, m) => {
                t.hash(state);
                m.hash(state);
            }
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                receiver.hash(state);
                result.hash(state);
            }
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner)
            | Type::SplatRef(inner) => inner.hash(state),
            Type::Proc(proc_type) => proc_type.hash(state),
            Type::Tuple(types) => types.hash(state),
            Type::Generic { base, args } => {
                base.hash(state);
                args.hash(state);
            }
            _ => {}
        }
    }
}

impl PartialOrd for Type {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Type {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let d = self.discriminant().cmp(&other.discriminant());
        if d != std::cmp::Ordering::Equal {
            return d;
        }
        self.cmp_inner(other)
    }
}

impl Type {
    fn discriminant(&self) -> u8 {
        match self {
            Type::Integer => 0,
            Type::Float => 1,
            Type::String => 2,
            Type::Symbol => 3,
            Type::Bool => 4,
            Type::True => 5,
            Type::False => 6,
            Type::Nil => 7,
            Type::Untyped => 8,
            Type::Todo => 9,
            Type::Void => 10,
            Type::LiteralInteger(_) => 11,
            Type::LiteralFloat(_) => 12,
            Type::LiteralString(_) => 13,
            Type::LiteralSymbol(_) => 14,
            Type::Array(_) => 15,
            Type::Hash(_, _) => 16,
            Type::Record(_) => 17,
            Type::Union(_) => 18,
            Type::Class(_) => 19,
            Type::Singleton(_) => 20,
            Type::ParamRef(_) => 21,
            Type::KeywordParamRef(_) => 22,
            Type::IvarRef(_) => 23,
            Type::GlobalVariableRef(_) => 37,
            Type::MethodReturnRef(_, _) => 24,
            Type::BlockReturnRef => 25,
            Type::PatternIndexRef(_, _) => 26,
            Type::PatternRestRef(_) => 27,
            Type::PatternTrailingRef(_, _) => 39,
            Type::BlockYieldRef(_, _) => 48,
            Type::PatternKeyRef(_, _) => 28,
            Type::PatternKeyRestRef(_, _) => 29,
            Type::ReceiverMethodRef(_, _) => 30,
            Type::DeferredSafeNavigation(_, _) => 42,
            Type::BlockCallRef(_, _) => 46,
            Type::SafeNavigationReceiver => 45,
            Type::TruthyProjection(_) => 40,
            Type::FalsyProjection(_) => 41,
            Type::NonNilProjection(_) => 43,
            Type::OrWriteReader(_) => 47,
            Type::SplatRef(_) => 44,
            Type::SelfType => 31,
            Type::InstanceType => 38,
            Type::Proc { .. } => 32,
            Type::Top => 33,
            Type::Bot => 34,
            Type::Intersection(_) => 35,
            Type::Tuple(_) => 36,
            // Shares its discriminant with `Class` for ordering compatibility with the old `Class("Base[args]")` representation.
            Type::Generic { .. } => 19,
        }
    }

    fn cmp_inner(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (Type::LiteralInteger(a), Type::LiteralInteger(b)) => a.cmp(b),
            (Type::LiteralFloat(a), Type::LiteralFloat(b)) => a.cmp(b),
            (Type::LiteralString(a), Type::LiteralString(b)) => a.cmp(b),
            (Type::LiteralSymbol(a), Type::LiteralSymbol(b)) => a.cmp(b),
            (Type::Array(a), Type::Array(b)) => a.cmp(b),
            (Type::Hash(k1, v1), Type::Hash(k2, v2)) => k1.cmp(k2).then(v1.cmp(v2)),
            (Type::Record(a), Type::Record(b)) => a.len().cmp(&b.len()).then_with(|| {
                for (f1, f2) in a.iter().zip(b.iter()) {
                    let c = f1.cmp(f2);
                    if c != Ordering::Equal {
                        return c;
                    }
                }
                Ordering::Equal
            }),
            (Type::Union(a), Type::Union(b)) => a.cmp(b),
            (Type::Class(a), Type::Class(b)) => a.cmp(b),
            (Type::Singleton(a), Type::Singleton(b)) => a.cmp(b),
            (Type::ParamRef(a), Type::ParamRef(b)) => a.cmp(b),
            (Type::KeywordParamRef(a), Type::KeywordParamRef(b)) => a.cmp(b),
            (Type::IvarRef(a), Type::IvarRef(b)) => a.cmp(b),
            (Type::MethodReturnRef(c1, m1), Type::MethodReturnRef(c2, m2)) => {
                c1.cmp(c2).then(m1.cmp(m2))
            }
            (Type::BlockReturnRef, Type::BlockReturnRef) => Ordering::Equal,
            (Type::PatternIndexRef(t1, i1), Type::PatternIndexRef(t2, i2)) => {
                t1.cmp(t2).then(i1.cmp(i2))
            }
            (Type::PatternRestRef(t1), Type::PatternRestRef(t2)) => t1.cmp(t2),
            (Type::PatternTrailingRef(t1, i1), Type::PatternTrailingRef(t2, i2)) => {
                t1.cmp(t2).then(i1.cmp(i2))
            }
            (Type::BlockYieldRef(t1, s1), Type::BlockYieldRef(t2, s2)) => {
                t1.cmp(t2).then(s1.cmp(s2))
            }
            (Type::PatternKeyRef(t1, k1), Type::PatternKeyRef(t2, k2)) => {
                t1.cmp(t2).then(k1.cmp(k2))
            }
            (Type::PatternKeyRestRef(t1, k1), Type::PatternKeyRestRef(t2, k2)) => {
                t1.cmp(t2).then(k1.cmp(k2))
            }
            (Type::ReceiverMethodRef(t1, m1), Type::ReceiverMethodRef(t2, m2)) => {
                t1.cmp(t2).then(m1.cmp(m2))
            }
            (Type::DeferredSafeNavigation(r1, v1), Type::DeferredSafeNavigation(r2, v2))
            | (Type::BlockCallRef(r1, v1), Type::BlockCallRef(r2, v2)) => {
                r1.cmp(r2).then(v1.cmp(v2))
            }
            (Type::TruthyProjection(t1), Type::TruthyProjection(t2))
            | (Type::FalsyProjection(t1), Type::FalsyProjection(t2))
            | (Type::NonNilProjection(t1), Type::NonNilProjection(t2))
            | (Type::OrWriteReader(t1), Type::OrWriteReader(t2))
            | (Type::SplatRef(t1), Type::SplatRef(t2)) => t1.cmp(t2),
            (Type::Proc(a), Type::Proc(b)) => a.cmp(b),
            (Type::Tuple(a), Type::Tuple(b)) => a.cmp(b),
            (Type::Intersection(a), Type::Intersection(b)) => a.cmp(b),
            // Since it shares a discriminant, comparisons involving `Generic` fall back to Display strings (compatible with the old flat representation).
            (Type::Generic { .. }, _) | (_, Type::Generic { .. }) => {
                self.to_string().cmp(&other.to_string())
            }
            _ => Ordering::Equal,
        }
    }
}

impl Type {
    pub(crate) fn replace_self_type(&self, self_type: &Type) -> Type {
        match self {
            Type::SelfType => self_type.clone(),
            Type::Union(parts) => {
                let preserve_short_circuit_array_shape =
                    Self::is_short_circuit_array_shape_union(self);
                let replaced: Vec<Type> = parts
                    .iter()
                    .map(|part| part.replace_self_type(self_type))
                    .collect();
                if preserve_short_circuit_array_shape && !replaced.contains(&Type::Untyped) {
                    Self::from_type_vec_preserve_short_circuit_array_shape(replaced)
                } else {
                    Self::from_type_vec_preserve_untyped(replaced)
                }
            }
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|part| part.replace_self_type(self_type))
                    .collect(),
            ),
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(inner.replace_self_type(self_type))))
            }
            Type::Hash(Some(key), Some(value)) => Type::Hash(
                Some(Box::new(key.replace_self_type(self_type))),
                Some(Box::new(value.replace_self_type(self_type))),
            ),
            Type::Hash(Some(key), None) => {
                Type::Hash(Some(Box::new(key.replace_self_type(self_type))), None)
            }
            Type::Hash(None, Some(value)) => {
                Type::Hash(None, Some(Box::new(value.replace_self_type(self_type))))
            }
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: field.value.replace_self_type(self_type),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Proc(proc_type) => Type::Proc(Box::new(
                proc_type.map_types(|ty| ty.replace_self_type(self_type)),
            )),
            Type::TruthyProjection(inner) => {
                Type::TruthyProjection(Box::new(inner.replace_self_type(self_type)))
            }
            Type::FalsyProjection(inner) => {
                Type::FalsyProjection(Box::new(inner.replace_self_type(self_type)))
            }
            Type::NonNilProjection(inner) => {
                Type::NonNilProjection(Box::new(inner.replace_self_type(self_type)))
            }
            Type::OrWriteReader(inner) => {
                Type::OrWriteReader(Box::new(inner.replace_self_type(self_type)))
            }
            Type::SplatRef(inner) => Type::SplatRef(Box::new(inner.replace_self_type(self_type))),
            Type::DeferredSafeNavigation(receiver, result) => Type::DeferredSafeNavigation(
                Box::new(receiver.replace_self_type(self_type)),
                Box::new(result.replace_self_type(self_type)),
            ),
            Type::BlockCallRef(call, block) => {
                Type::BlockCallRef(call.clone(), Box::new(block.replace_self_type(self_type)))
            }
            Type::Tuple(types) => Type::Tuple(
                types
                    .iter()
                    .map(|ty| ty.replace_self_type(self_type))
                    .collect(),
            ),
            Type::Generic { base, args } => Type::Generic {
                base: *base,
                args: args
                    .iter()
                    .map(|ty| ty.replace_self_type(self_type))
                    .collect(),
            },
            _ => self.clone(),
        }
    }

    /// Gate to avoid triggering union renormalization for subtrees that don't contain `instance`.
    pub(crate) fn contains_instance_type(&self) -> bool {
        match self {
            Type::InstanceType => true,
            Type::Union(parts) | Type::Intersection(parts) | Type::Tuple(parts) => {
                parts.iter().any(Type::contains_instance_type)
            }
            Type::Generic { args, .. } => args.iter().any(Type::contains_instance_type),
            Type::Array(Some(inner)) => inner.contains_instance_type(),
            Type::Hash(key, value) => {
                key.as_deref().is_some_and(Type::contains_instance_type)
                    || value.as_deref().is_some_and(Type::contains_instance_type)
            }
            Type::Record(fields) => fields.iter().any(|f| f.value.contains_instance_type()),
            Type::TruthyProjection(inner)
            | Type::FalsyProjection(inner)
            | Type::NonNilProjection(inner)
            | Type::OrWriteReader(inner)
            | Type::SplatRef(inner) => inner.contains_instance_type(),
            Type::DeferredSafeNavigation(receiver, result)
            | Type::BlockCallRef(receiver, result) => {
                receiver.contains_instance_type() || result.contains_instance_type()
            }
            Type::Proc(proc_type) => {
                proc_type.return_type.contains_instance_type()
                    || proc_type.params.iter().any(Type::contains_instance_type)
            }
            _ => false,
        }
    }

    /// The type with every occurrence of `needle` replaced, at any depth.
    pub(crate) fn replacing(&self, needle: &Type, replacement: &Type) -> Type {
        if self == needle {
            return replacement.clone();
        }
        let sub = |ty: &Type| ty.replacing(needle, replacement);
        let boxed = |ty: &Type| Box::new(ty.replacing(needle, replacement));
        match self {
            Type::Union(parts) => {
                Type::from_type_vec_preserve_untyped(parts.iter().map(sub).collect())
            }
            Type::Intersection(parts) => Type::Intersection(parts.iter().map(sub).collect()),
            Type::Tuple(parts) => Type::Tuple(parts.iter().map(sub).collect()),
            Type::Generic { base, args } => Type::Generic {
                base: *base,
                args: args.iter().map(sub).collect(),
            },
            Type::Array(Some(inner)) => Type::Array(Some(boxed(inner))),
            Type::Hash(key, value) => {
                Type::Hash(key.as_deref().map(boxed), value.as_deref().map(boxed))
            }
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: sub(&field.value),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Proc(proc_type) => Type::Proc(Box::new(proc_type.map_types(sub))),
            Type::ReceiverMethodRef(receiver, method) => {
                Type::ReceiverMethodRef(boxed(receiver), *method)
            }
            Type::TruthyProjection(inner) => Type::TruthyProjection(boxed(inner)),
            Type::FalsyProjection(inner) => Type::FalsyProjection(boxed(inner)),
            Type::NonNilProjection(inner) => Type::NonNilProjection(boxed(inner)),
            Type::OrWriteReader(inner) => Type::OrWriteReader(boxed(inner)),
            Type::SplatRef(inner) => Type::SplatRef(boxed(inner)),
            Type::DeferredSafeNavigation(receiver, result) => {
                Type::DeferredSafeNavigation(boxed(receiver), boxed(result))
            }
            Type::BlockCallRef(call, block) => Type::BlockCallRef(boxed(call), boxed(block)),
            _ => self.clone(),
        }
    }

    pub(crate) fn replace_instance_type(&self, instance_type: &Type) -> Type {
        if !self.contains_instance_type() {
            return self.clone();
        }
        match self {
            Type::InstanceType => instance_type.clone(),
            Type::Union(parts) => Type::from_type_vec_preserve_untyped(
                parts
                    .iter()
                    .map(|part| part.replace_instance_type(instance_type))
                    .collect(),
            ),
            Type::Intersection(parts) => Type::Intersection(
                parts
                    .iter()
                    .map(|part| part.replace_instance_type(instance_type))
                    .collect(),
            ),
            Type::Array(Some(inner)) => {
                Type::Array(Some(Box::new(inner.replace_instance_type(instance_type))))
            }
            Type::Hash(key, value) => Type::Hash(
                key.as_ref()
                    .map(|key| Box::new(key.replace_instance_type(instance_type))),
                value
                    .as_ref()
                    .map(|value| Box::new(value.replace_instance_type(instance_type))),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: field.value.replace_instance_type(instance_type),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Proc(proc_type) => Type::Proc(Box::new(
                proc_type.map_types(|ty| ty.replace_instance_type(instance_type)),
            )),
            Type::TruthyProjection(inner) => {
                Type::TruthyProjection(Box::new(inner.replace_instance_type(instance_type)))
            }
            Type::FalsyProjection(inner) => {
                Type::FalsyProjection(Box::new(inner.replace_instance_type(instance_type)))
            }
            Type::NonNilProjection(inner) => {
                Type::NonNilProjection(Box::new(inner.replace_instance_type(instance_type)))
            }
            Type::OrWriteReader(inner) => {
                Type::OrWriteReader(Box::new(inner.replace_instance_type(instance_type)))
            }
            Type::SplatRef(inner) => {
                Type::SplatRef(Box::new(inner.replace_instance_type(instance_type)))
            }
            Type::DeferredSafeNavigation(receiver, result) => Type::DeferredSafeNavigation(
                Box::new(receiver.replace_instance_type(instance_type)),
                Box::new(result.replace_instance_type(instance_type)),
            ),
            Type::BlockCallRef(call, block) => Type::BlockCallRef(
                call.clone(),
                Box::new(block.replace_instance_type(instance_type)),
            ),
            Type::Tuple(types) => Type::Tuple(
                types
                    .iter()
                    .map(|ty| ty.replace_instance_type(instance_type))
                    .collect(),
            ),
            Type::Generic { base, args } => Type::Generic {
                base: *base,
                args: args
                    .iter()
                    .map(|ty| ty.replace_instance_type(instance_type))
                    .collect(),
            },
            _ => self.clone(),
        }
    }

    fn is_booleanish(&self) -> bool {
        matches!(self, Type::Bool | Type::True | Type::False)
    }

    fn dedup_rendered_preserve_order(types: &[Type]) -> Vec<String> {
        let mut unique = Vec::new();
        let merged_proc = Self::merged_proc_member(types);
        let mut proc_written = false;
        for ty in types {
            let is_proc =
                matches!(ty, Type::Proc(proc_type) if proc_type.kind == CallableKind::Proc);
            let rendered = match &merged_proc {
                Some(_) if is_proc && proc_written => continue,
                Some(merged) if is_proc => {
                    proc_written = true;
                    merged.to_string()
                }
                _ => ty.to_string(),
            };
            if !unique.contains(&rendered) {
                unique.push(rendered);
            }
        }
        unique
    }

    /// Several procs in one union render as one proc returning the union of their returns.
    fn merged_proc_member(types: &[Type]) -> Option<Type> {
        let procs: Vec<&ProcType> = types
            .iter()
            .filter_map(|ty| match ty {
                Type::Proc(proc_type) if proc_type.kind == CallableKind::Proc => {
                    Some(proc_type.as_ref())
                }
                _ => None,
            })
            .collect();
        let first = procs.first()?;
        if procs.len() < 2 {
            return None;
        }
        let returns = procs.iter().map(|p| p.return_type.clone()).collect();
        let same_shape = first.exact_params
            && procs
                .iter()
                .all(|p| p.exact_params && p.params.len() == first.params.len());
        let (params, exact_params) = if same_shape {
            let params = (0..first.params.len())
                .map(|index| {
                    let param = &first.params[index];
                    if procs.iter().all(|p| &p.params[index] == param) {
                        param.clone()
                    } else {
                        Type::Untyped
                    }
                })
                .collect();
            (params, true)
        } else {
            let takes_params = procs.iter().any(|p| !p.params.is_empty());
            (vec![Type::Untyped; usize::from(takes_params)], false)
        };
        Some(Type::proc(
            params,
            Type::from_type_vec(returns),
            exact_params,
            None,
        ))
    }

    pub fn union_with(self, other: Type) -> Type {
        let mut parts = Vec::new();
        Self::collect_union_parts(self, &mut parts);
        Self::collect_union_parts(other, &mut parts);
        Self::sort_dedup_parts(&mut parts);

        let had_untyped = parts.contains(&Type::Untyped);
        parts.retain(|ty| *ty != Type::Untyped);
        // Don't narrow `untyped | bot` down to bot (the untyped branch "may still return a value").
        if had_untyped && !parts.is_empty() && parts.iter().all(|ty| *ty == Type::Bot) {
            return Type::Untyped;
        }

        let types = Self::merge_array_union(parts, false);
        let types = Self::subsume_literals(types);
        match types.len() {
            0 => Type::Untyped,
            1 => types.into_iter().next().unwrap(),
            _ => Type::Union(types),
        }
    }

    fn collect_union_parts(ty: Type, parts: &mut Vec<Type>) {
        match ty {
            Type::Union(inner) => {
                for t in inner {
                    Self::collect_union_parts(t, parts);
                }
            }
            other => {
                parts.push(other);
            }
        }
    }

    fn sort_dedup_parts(parts: &mut Vec<Type>) {
        parts.sort_unstable();
        parts.dedup();
    }

    fn subsume_literals(types: Vec<Type>) -> Vec<Type> {
        let has_integer = types.iter().any(|t| matches!(t, Type::Integer));
        let has_float = types.iter().any(|t| matches!(t, Type::Float));
        let has_string = types.iter().any(|t| matches!(t, Type::String));
        let has_symbol = types.iter().any(|t| matches!(t, Type::Symbol));
        let has_bool = types.iter().any(|t| matches!(t, Type::Bool));

        types
            .into_iter()
            .filter(|t| match t {
                Type::LiteralInteger(_) => !has_integer,
                Type::LiteralFloat(_) => !has_float,
                Type::LiteralString(_) => !has_string,
                Type::LiteralSymbol(_) => !has_symbol,
                Type::True | Type::False => !has_bool,
                _ => true,
            })
            .collect()
    }

    fn merge_array_union(types: Vec<Type>, preserve_short_circuit_empty_tuple: bool) -> Vec<Type> {
        let mut array_like: Vec<Type> = Vec::new();
        let mut others: Vec<Type> = Vec::new();
        for t in types {
            if matches!(t, Type::Array(Some(_)) | Type::Tuple(_)) {
                array_like.push(t);
            } else {
                others.push(t);
            }
        }
        if array_like.len() > 1 {
            let all_tuples = array_like.iter().all(|t| matches!(t, Type::Tuple(_)));
            let keep_tuple_union = all_tuples && {
                let lengths: Vec<_> = array_like
                    .iter()
                    .filter_map(|ty| match ty {
                        Type::Tuple(elems) => Some(elems.len()),
                        _ => None,
                    })
                    .collect();
                let nonempty_length = lengths.iter().copied().find(|len| *len > 0);
                let same_nonempty_length = nonempty_length
                    .is_some_and(|length| lengths.iter().all(|other| *other == length));
                same_nonempty_length
                    || (preserve_short_circuit_empty_tuple
                        && lengths.contains(&0)
                        && nonempty_length.is_some_and(|length| {
                            lengths.iter().all(|other| *other == 0 || *other == length)
                        }))
            };
            if keep_tuple_union {
                others.extend(array_like);
            } else {
                let mut elem_types = Vec::new();
                for a in array_like {
                    match a {
                        Type::Array(Some(inner)) => elem_types.push(*inner),
                        Type::Tuple(elems) => elem_types.extend(elems),
                        _ => {}
                    }
                }
                let merged_elem = Self::from_type_vec(elem_types);
                others.push(Type::Array(Some(Box::new(merged_elem))));
            }
        } else {
            others.extend(array_like);
        }
        Self::merge_hash_union(others)
    }

    // Drops a `Hash[K1, V1]` member when another `Hash[K2, V2]` member has every key
    // and value type of it. Each conditional `h[k] = v` otherwise doubles the union
    // with hashes that only hold a subset of the keys, while hashes with unrelated
    // keys keep their key/value pairing.
    fn merge_hash_union(mut types: Vec<Type>) -> Vec<Type> {
        fn hash_parts(ty: &Type) -> Option<(Vec<&Type>, Vec<&Type>)> {
            match ty {
                Type::Hash(Some(key), Some(value)) => {
                    Some((key.union_members(), value.union_members()))
                }
                _ => None,
            }
        }
        if types
            .iter()
            .filter(|ty| matches!(ty, Type::Hash(Some(_), Some(_))))
            .count()
            < 2
        {
            return types;
        }
        let parts: Vec<_> = types.iter().map(hash_parts).collect();
        let within = |inner: usize, outer: usize| match (&parts[inner], &parts[outer]) {
            (Some((keys, values)), Some((outer_keys, outer_values))) => {
                keys.iter().all(|key| outer_keys.contains(key))
                    && values.iter().all(|value| outer_values.contains(value))
            }
            _ => false,
        };
        // Equal sets in a different member order keep only the first.
        let subsumed = |index: usize| {
            (0..parts.len()).any(|other| {
                other != index && within(index, other) && (other < index || !within(other, index))
            })
        };
        let keep: Vec<bool> = (0..types.len()).map(|index| !subsumed(index)).collect();
        let mut index = 0;
        types.retain(|_| {
            let kept = keep[index];
            index += 1;
            kept
        });
        types
    }

    pub fn simple_array() -> Type {
        Type::Array(None)
    }

    pub fn simple_hash() -> Type {
        Type::Hash(None, None)
    }

    pub fn union_parts_saturated(types: &[Type]) -> bool {
        if types.len() <= Self::UNION_CARDINALITY_LIMIT {
            return false;
        }
        let mut sorted: Vec<&Type> = types.iter().collect();
        sorted.sort_unstable();
        sorted.dedup();
        sorted.len() > Self::UNION_CARDINALITY_LIMIT
    }

    // Avoids sorting on every append to stay O(N) (merging param slots for popular methods was quadratic otherwise).
    pub fn append_union_parts(types: &mut Vec<Type>, new_type: Type) {
        let tail_start = types.len();
        Self::collect_union_parts(new_type, types);
        Self::drop_untyped_tail(types, tail_start);
    }

    fn drop_untyped_tail(types: &mut Vec<Type>, tail_start: usize) {
        let mut idx = tail_start;
        while idx < types.len() {
            if types[idx] == Type::Untyped {
                types.swap_remove(idx);
            } else {
                idx += 1;
            }
        }
        if types.len() > Self::UNION_DEDUP_FLUSH_LIMIT {
            Self::sort_dedup_parts(types);
        }
    }

    /// `append_union_parts` for a call-site argument. A `bot` argument comes from an unreachable
    /// call and adds no part. An argument with an `untyped` arm tells as little as a plain
    /// `untyped` one, so its typed arms add nothing. Like `from_type_vec`, `untyped | nil` stays
    /// unknown, so it keeps `untyped` beside `nil`.
    pub fn append_argument_parts(types: &mut Vec<Type>, argument: Type) {
        let tail_start = types.len();
        Self::collect_union_parts(argument, types);
        let tail = &types[tail_start..];
        if tail.iter().all(|ty| *ty == Type::Bot) {
            types.truncate(tail_start);
            return;
        }
        if tail.contains(&Type::Untyped) {
            let has_nil = tail.contains(&Type::Nil);
            types.truncate(tail_start);
            if has_nil {
                types.extend([Type::Untyped, Type::Nil]);
            }
            return;
        }
        Self::drop_untyped_tail(types, tail_start);
    }

    pub fn merge_into_vec(types: &mut Vec<Type>, new_type: Type) {
        let mut parts = Vec::with_capacity(types.len() + 1);
        for ty in types.drain(..) {
            Self::collect_union_parts(ty, &mut parts);
        }
        Self::collect_union_parts(new_type, &mut parts);
        Self::sort_dedup_parts(&mut parts);
        parts.retain(|ty| *ty != Type::Untyped);

        *types = parts;
    }

    // Exceeding the union cap degrades to `untyped` (keeps RBS output and sort/dedup cost bounded).
    pub const UNION_CARDINALITY_LIMIT: usize = 4096;
    const UNION_DEDUP_FLUSH_LIMIT: usize = Self::UNION_CARDINALITY_LIMIT * 2;
    const PARAM_TUPLE_MERGE_LIMIT: usize = 64;

    pub fn from_type_vec(types: Vec<Type>) -> Type {
        let mut parts = Vec::new();
        for t in types {
            Self::collect_union_parts(t, &mut parts);
            if parts.len() > Self::UNION_DEDUP_FLUSH_LIMIT {
                Self::sort_dedup_parts(&mut parts);
                if parts.len() > Self::UNION_CARDINALITY_LIMIT {
                    crate::guard_stats::hit(crate::guard_stats::Guard::UnionCardinality);
                    return Type::Untyped;
                }
            }
        }
        Self::sort_dedup_parts(&mut parts);
        if parts.len() > Self::UNION_CARDINALITY_LIMIT {
            crate::guard_stats::hit(crate::guard_stats::Guard::UnionCardinality);
            return Type::Untyped;
        }
        let had_untyped = parts.contains(&Type::Untyped);
        parts.retain(|ty| *ty != Type::Untyped);
        // Don't narrow `nil | untyped` down to nil (if all that's left is nil, it's still "unknown").
        if had_untyped && !parts.is_empty() && parts.iter().all(|ty| *ty == Type::Nil) {
            return Type::Untyped;
        }
        // Don't narrow `untyped | bot` down to bot either (same rule as `union_with`).
        if had_untyped && !parts.is_empty() && parts.iter().all(|ty| *ty == Type::Bot) {
            return Type::Untyped;
        }
        if parts.len() > 1 {
            parts.retain(|ty| *ty != Type::Bot);
        }

        let result = Self::merge_array_union(parts, false);
        let result = Self::subsume_literals(result);
        match result.len() {
            0 => Type::Untyped,
            1 => result.into_iter().next().unwrap(),
            _ => Type::Union(result),
        }
    }

    /// A union with an `untyped` member, such as RBS `untyped | 0`.
    pub fn has_untyped_member(&self) -> bool {
        matches!(self, Type::Union(members) if members.contains(&Type::Untyped))
    }

    pub fn from_type_vec_preserve_untyped(types: Vec<Type>) -> Type {
        let mut parts = Vec::new();
        for t in types {
            Self::collect_union_parts(t, &mut parts);
            if parts.len() > Self::UNION_DEDUP_FLUSH_LIMIT {
                Self::sort_dedup_parts(&mut parts);
                if parts.len() > Self::UNION_CARDINALITY_LIMIT {
                    crate::guard_stats::hit(crate::guard_stats::Guard::UnionCardinality);
                    return Type::Untyped;
                }
            }
        }
        Self::sort_dedup_parts(&mut parts);
        if parts.len() > Self::UNION_CARDINALITY_LIMIT {
            crate::guard_stats::hit(crate::guard_stats::Guard::UnionCardinality);
            return Type::Untyped;
        }
        if parts.len() > 1 {
            parts.retain(|ty| *ty != Type::Bot);
        }

        let result = Self::merge_array_union(parts, false);
        let result = Self::subsume_literals(result);
        match result.len() {
            0 => Type::Untyped,
            1 => result.into_iter().next().unwrap(),
            _ => Type::Union(result),
        }
    }

    pub(crate) fn from_type_vec_preserve_short_circuit_array_shape(types: Vec<Type>) -> Type {
        let mut parts = Vec::new();
        for ty in types {
            Self::collect_union_parts(ty, &mut parts);
            if parts.len() > Self::UNION_DEDUP_FLUSH_LIMIT {
                Self::sort_dedup_parts(&mut parts);
                if parts.len() > Self::UNION_CARDINALITY_LIMIT {
                    crate::guard_stats::hit(crate::guard_stats::Guard::UnionCardinality);
                    return Type::Untyped;
                }
            }
        }
        Self::sort_dedup_parts(&mut parts);
        if parts.len() > Self::UNION_CARDINALITY_LIMIT {
            crate::guard_stats::hit(crate::guard_stats::Guard::UnionCardinality);
            return Type::Untyped;
        }
        if parts.len() > 1 {
            parts.retain(|ty| *ty != Type::Bot);
        }

        let result = Self::merge_array_union(parts, true);
        let result = Self::subsume_literals(result);
        match result.len() {
            0 => Type::Untyped,
            1 => result.into_iter().next().unwrap(),
            _ => Type::Union(result),
        }
    }

    pub(crate) fn is_short_circuit_array_shape_union(ty: &Type) -> bool {
        let Type::Union(parts) = ty else {
            return false;
        };
        let mut has_empty_tuple = false;
        let mut has_literal_element = false;
        let mut nonempty_length = None;
        for part in parts {
            match part {
                Type::Tuple(elements) if elements.is_empty() => has_empty_tuple = true,
                Type::Tuple(elements) => {
                    has_literal_element |= elements.iter().any(|element| {
                        matches!(
                            element,
                            Type::LiteralInteger(_)
                                | Type::LiteralFloat(_)
                                | Type::LiteralString(_)
                                | Type::LiteralSymbol(_)
                                | Type::True
                                | Type::False
                        )
                    });
                    if nonempty_length.is_some_and(|length| length != elements.len()) {
                        return false;
                    }
                    nonempty_length = Some(elements.len());
                }
                Type::Array(Some(_)) => return false,
                _ => {}
            }
        }
        has_empty_tuple && nonempty_length.is_some() && has_literal_element
    }

    /// A call result that stays unknown no matter when it is resolved.
    pub fn is_unknown_call_result(&self) -> bool {
        match self {
            Type::Untyped => true,
            Type::ReceiverMethodRef(receiver, _) => receiver.is_unknown_call_result(),
            _ => false,
        }
    }

    pub(crate) fn union_member_slice(&self) -> &[Type] {
        match self {
            Type::Union(parts) => parts,
            other => std::slice::from_ref(other),
        }
    }

    /// Every member is an array or a tuple.
    pub fn is_array_or_tuple(&self) -> bool {
        self.union_member_slice()
            .iter()
            .all(|member| matches!(member, Type::Tuple(_) | Type::Array(Some(_))))
    }

    pub fn union_has_array_or_tuple(&self) -> bool {
        self.union_member_slice()
            .iter()
            .any(|member| matches!(member, Type::Tuple(_) | Type::Array(Some(_))))
    }

    /// The array in `existing` after `changed` was written to it in place any number of times.
    /// The elements of `changed` and of the arrays in `existing` make one array; the other
    /// members of `existing` (`nil`) are kept.
    pub fn array_after_changes_any_times(existing: &Type, changed: &Type) -> Type {
        let mut elements = Vec::new();
        let mut others = Vec::new();
        for part in existing
            .union_member_slice()
            .iter()
            .chain(changed.union_member_slice())
        {
            match part {
                Type::Tuple(items) => elements.extend(items.iter().cloned()),
                Type::Array(Some(inner)) => elements.push(inner.as_ref().clone()),
                other => others.push(other.clone()),
            }
        }
        let array = if elements.is_empty() {
            Type::Tuple(Vec::new())
        } else {
            Type::Array(Some(Box::new(Type::from_type_vec(elements))))
        };
        others.push(array);
        Type::from_type_vec(others)
    }

    pub fn widen_tuple_to_array(self) -> Type {
        match self {
            Type::Tuple(elems) => {
                let widened_elems: Vec<Type> = elems
                    .into_iter()
                    .map(|e| e.widen_tuple_to_array())
                    .collect();
                let elem_ty = Self::from_type_vec(widened_elems);
                Type::Array(Some(Box::new(elem_ty)))
            }
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(inner.widen_tuple_to_array()))),
            Type::Union(parts) => {
                let widened: Vec<Type> = parts
                    .into_iter()
                    .map(|p| p.widen_tuple_to_array())
                    .collect();
                Self::from_type_vec(widened)
            }
            other => other,
        }
    }

    // Equal-length Tuples are unioned positionally to preserve shape; a length mismatch or mixed-in plain Array degrades to Array.
    pub fn merge_param_arg_vec(types: Vec<Type>) -> Type {
        if types.is_empty() {
            return Type::Untyped;
        }
        let mut flat: Vec<Type> = Vec::new();
        for t in types {
            Self::collect_union_parts(t, &mut flat);
        }
        let mut tuple_groups: Vec<Vec<Type>> = Vec::new();
        let mut has_plain_array = false;
        let mut others: Vec<Type> = Vec::new();
        for part in flat {
            match part {
                Type::Tuple(elems) => tuple_groups.push(elems),
                arr @ Type::Array(Some(_)) => {
                    has_plain_array = true;
                    others.push(arr);
                }
                other => others.push(other),
            }
        }
        if !tuple_groups.is_empty() {
            let len = tuple_groups[0].len();
            let uniform = !has_plain_array
                && len <= Self::PARAM_TUPLE_MERGE_LIMIT
                && tuple_groups.iter().all(|t| t.len() == len);
            if uniform {
                let columns: Vec<Type> = (0..len)
                    .map(|i| {
                        Self::from_type_vec(tuple_groups.iter().map(|t| t[i].clone()).collect())
                    })
                    .collect();
                others.push(Type::Tuple(columns));
            } else {
                let all: Vec<Type> = tuple_groups.into_iter().flatten().collect();
                others.push(Type::Array(Some(Box::new(Self::from_type_vec(all)))));
            }
        }
        Self::from_type_vec(others)
    }

    // Widens scalars/literals to their class; a heterogeneous Tuple keeps its shape, a homogeneous one becomes an Array.
    pub fn widen_arg_for_param(self) -> Type {
        match self {
            Type::LiteralInteger(_) => Type::Integer,
            Type::LiteralFloat(_) => Type::Float,
            Type::LiteralString(_) => Type::String,
            Type::LiteralSymbol(_) => Type::Symbol,
            Type::True | Type::False => Type::Bool,
            Type::Record(fields) => Type::Record(
                fields
                    .into_iter()
                    .map(|field| RecordField {
                        value: field.value.widen_arg_for_param(),
                        key: field.key,
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Tuple(elems) => {
                let widened: Vec<Type> = elems.into_iter().map(Type::widen_arg_for_param).collect();
                // A homogeneous tuple becomes an Array to avoid overfitting to a fixed arity.
                match widened.first() {
                    Some(first) if widened.iter().all(|e| e == first) => {
                        Type::Array(Some(Box::new(widened.into_iter().next().unwrap())))
                    }
                    _ => Type::Tuple(widened),
                }
            }
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(inner.widen_arg_for_param()))),
            Type::Hash(k, v) => Type::Hash(
                k.map(|k| Box::new(k.widen_arg_for_param())),
                v.map(|v| Box::new(v.widen_arg_for_param())),
            ),
            Type::Intersection(types) => {
                Type::Intersection(types.into_iter().map(|t| t.widen_arg_for_param()).collect())
            }
            Type::Union(parts) => {
                let widened = parts.into_iter().map(Type::widen_arg_for_param).collect();
                Self::from_type_vec_preserve_untyped(widened)
            }
            Type::Generic { base, args } => Type::Generic {
                base,
                args: args.into_iter().map(Type::widen_arg_for_param).collect(),
            },
            other => other,
        }
    }

    pub fn widen(&self) -> Type {
        match self {
            Type::LiteralInteger(_) => Type::Integer,
            Type::LiteralFloat(_) => Type::Float,
            Type::LiteralString(_) => Type::String,
            Type::LiteralSymbol(_) => Type::Symbol,
            Type::True | Type::False => Type::Bool,
            Type::Union(types) => {
                let widened: Vec<Type> = types.iter().map(|t| t.widen()).collect();
                Self::from_type_vec(widened)
            }
            Type::Intersection(types) => {
                Type::Intersection(types.iter().map(|t| t.widen()).collect())
            }
            Type::Array(Some(inner)) => Type::Array(Some(Box::new(inner.widen()))),
            Type::Hash(Some(k), Some(v)) => {
                Type::Hash(Some(Box::new(k.widen())), Some(Box::new(v.widen())))
            }
            Type::Hash(Some(k), None) => Type::Hash(Some(Box::new(k.widen())), None),
            Type::Hash(None, Some(v)) => Type::Hash(None, Some(Box::new(v.widen()))),
            Type::Tuple(types) => Type::Tuple(types.iter().map(|t| t.widen()).collect()),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|field| RecordField {
                        key: field.key.clone(),
                        value: field.value.widen(),
                        optional: field.optional,
                    })
                    .collect(),
            ),
            Type::Generic { base, args } => Type::Generic {
                base: *base,
                args: args.iter().map(|t| t.widen()).collect(),
            },
            _ => self.clone(),
        }
    }

    pub fn class_like_base(&self) -> Option<&str> {
        match self {
            Type::Class(name) | Type::Singleton(name) => Some(name.as_str()),
            Type::Generic { base, .. } => Some(base.as_str()),
            _ => None,
        }
    }

    pub fn generic_args(&self) -> &[Type] {
        match self {
            Type::Generic { args, .. } => args,
            _ => &[],
        }
    }

    #[inline]
    pub fn generic(base: Sym, args: impl Into<Box<[Type]>>) -> Type {
        Type::Generic {
            base,
            args: args.into(),
        }
    }
}

impl Type {
    /// Unknown values and references left unresolved at display time both print as `untyped`.
    pub(crate) fn renders_as_untyped(&self) -> bool {
        matches!(
            self,
            Type::Untyped
                | Type::ParamRef(_)
                | Type::KeywordParamRef(_)
                | Type::IvarRef(_)
                | Type::GlobalVariableRef(_)
                | Type::MethodReturnRef(_, _)
                | Type::BlockReturnRef
                | Type::PatternIndexRef(_, _)
                | Type::PatternRestRef(_)
                | Type::PatternTrailingRef(_, _)
                | Type::BlockYieldRef(_, _)
                | Type::PatternKeyRef(_, _)
                | Type::PatternKeyRestRef(_, _)
                | Type::ReceiverMethodRef(_, _)
                | Type::DeferredSafeNavigation(_, _)
                | Type::BlockCallRef(_, _)
                | Type::SafeNavigationReceiver
                | Type::TruthyProjection(_)
                | Type::FalsyProjection(_)
                | Type::NonNilProjection(_)
                | Type::OrWriteReader(_)
                | Type::SplatRef(_)
        )
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Integer => write!(f, "Integer"),
            Type::Float => write!(f, "Float"),
            Type::String => write!(f, "String"),
            Type::Symbol => write!(f, "Symbol"),
            Type::Bool => write!(f, "bool"),
            Type::True => write!(f, "true"),
            Type::False => write!(f, "false"),
            Type::Nil => write!(f, "nil"),
            Type::Untyped => write!(f, "untyped"),
            Type::Todo => write!(f, "__todo__"),
            Type::Void => write!(f, "void"),
            Type::Top => write!(f, "top"),
            Type::Bot => write!(f, "bot"),
            Type::Intersection(types) => {
                let parts = Self::dedup_rendered_preserve_order(types);
                write!(f, "{}", parts.join(" & "))
            }
            Type::LiteralInteger(v) => write!(f, "{v}"),
            // RBS has no float literal types.
            Type::LiteralFloat(_) => write!(f, "Float"),
            Type::LiteralString(v) => {
                write!(f, "\"{}\"", escape_rbs_string_literal(v))
            }
            Type::LiteralSymbol(v) if is_plain_rbs_symbol(v) => write!(f, ":{v}"),
            Type::LiteralSymbol(v) => write!(f, ":\"{}\"", escape_rbs_string_literal(v)),
            Type::Array(None) => write!(f, "Array[untyped]"),
            Type::Array(Some(inner)) => write!(f, "Array[{inner}]"),
            Type::Hash(None, None) => write!(f, "Hash[untyped, untyped]"),
            Type::Hash(Some(k), Some(v)) => write!(f, "Hash[{k}, {v}]"),
            Type::Hash(Some(k), None) => write!(f, "Hash[{k}, untyped]"),
            Type::Hash(None, Some(v)) => write!(f, "Hash[untyped, {v}]"),
            Type::Record(fields) => {
                write!(f, "{{ ")?;
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{field}")?;
                }
                write!(f, " }}")
            }
            // `untyped | X` is `untyped` in RBS; the arms stay in the inferred type for dispatch.
            Type::Union(types) if types.iter().any(Type::renders_as_untyped) => {
                write!(f, "untyped")
            }
            Type::Union(types) => {
                let has_nil = types.iter().any(|t| matches!(t, Type::Nil));
                let non_nil: Vec<&Type> =
                    types.iter().filter(|t| !matches!(t, Type::Nil)).collect();
                let boolean_union =
                    non_nil.len() > 1 && non_nil.iter().all(|ty| ty.is_booleanish());
                let absorbs_nil = non_nil.iter().any(|t| matches!(t, Type::Top | Type::Bot));
                if boolean_union {
                    if has_nil {
                        write!(f, "bool?")
                    } else {
                        write!(f, "bool")
                    }
                } else if has_nil
                    && non_nil.len() == 1
                    && matches!(non_nil[0], Type::True | Type::False)
                {
                    if f.alternate() {
                        write!(f, "({} | nil)", non_nil[0])
                    } else {
                        write!(f, "{} | nil", non_nil[0])
                    }
                } else if has_nil && !non_nil.is_empty() && !absorbs_nil {
                    let non_nil_parts = Self::dedup_rendered_preserve_order(
                        &non_nil.iter().copied().cloned().collect::<Vec<_>>(),
                    );
                    let needs_parens = non_nil_parts.len() > 1
                        || non_nil.len() == 1 && matches!(non_nil[0], Type::Intersection(_));
                    if needs_parens {
                        write!(f, "({})?", non_nil_parts.join(" | "))
                    } else {
                        write!(f, "{}?", non_nil_parts[0])
                    }
                } else {
                    let parts = Self::dedup_rendered_preserve_order(types);
                    let needs_parens = parts.len() > 1;
                    if needs_parens && f.alternate() {
                        write!(f, "(")?;
                    }
                    write!(f, "{}", parts.join(" | "))?;
                    if needs_parens && f.alternate() {
                        write!(f, ")")?;
                    }
                    Ok(())
                }
            }
            Type::Class(name) if name.starts_with("MatchData[") => write!(f, "MatchData"),
            // `Array` / `Hash` instances with unknown elements: RBS rejects the bare names.
            Type::Class(name) if name.as_ref() == "Array" => write!(f, "Array[untyped]"),
            Type::Class(name) if name.as_ref() == "Hash" => write!(f, "Hash[untyped, untyped]"),
            Type::Class(name) => write!(f, "{name}"),
            Type::Singleton(name) => write!(f, "singleton({name})"),
            Type::ParamRef(_) => write!(f, "untyped"),
            Type::KeywordParamRef(_) => write!(f, "untyped"),
            Type::IvarRef(_) => write!(f, "untyped"),
            Type::GlobalVariableRef(_) => write!(f, "untyped"),
            Type::MethodReturnRef(_, _) => write!(f, "untyped"),
            Type::BlockReturnRef => write!(f, "untyped"),
            Type::PatternIndexRef(_, _) => write!(f, "untyped"),
            Type::PatternRestRef(_) => write!(f, "untyped"),
            Type::PatternTrailingRef(_, _) => write!(f, "untyped"),
            Type::BlockYieldRef(_, _) => write!(f, "untyped"),
            Type::PatternKeyRef(_, _) => write!(f, "untyped"),
            Type::PatternKeyRestRef(_, _) => write!(f, "untyped"),
            Type::ReceiverMethodRef(_, _) => write!(f, "untyped"),
            Type::DeferredSafeNavigation(_, _)
            | Type::BlockCallRef(_, _)
            | Type::SafeNavigationReceiver => write!(f, "untyped"),
            Type::SplatRef(inner) => write!(f, "{}", Type::splat_fallback(inner)),
            Type::TruthyProjection(_)
            | Type::FalsyProjection(_)
            | Type::NonNilProjection(_)
            | Type::OrWriteReader(_) => write!(f, "untyped"),
            Type::SelfType => write!(f, "self"),
            Type::InstanceType => write!(f, "instance"),
            // Parenthesized so the proc type stays one type inside a union, `?` or parameter list.
            Type::Proc(proc_type) if proc_type.kind == CallableKind::Method => write!(f, "Method"),
            Type::Proc(proc_type) if proc_type.kind == CallableKind::UnboundMethod => {
                write!(f, "UnboundMethod")
            }
            Type::Proc(proc_type) => {
                let return_type = format!("{:#}", proc_type.return_type);
                if return_type == "untyped" {
                    write!(f, "Proc")
                } else if proc_type.params.is_empty() {
                    write!(f, "(^() -> {return_type})")
                } else if proc_type.exact_params {
                    let params: Vec<std::string::String> = proc_type
                        .params
                        .iter()
                        .map(|param| format!("{param:#}"))
                        .collect();
                    write!(f, "(^({}) -> {return_type})", params.join(", "))
                } else {
                    write!(f, "(^(?) -> {return_type})")
                }
            }
            Type::Tuple(types) => {
                if types.is_empty() {
                    return write!(f, "[ ]");
                }
                write!(f, "[")?;
                let parts: Vec<std::string::String> = types.iter().map(|t| t.to_string()).collect();
                write!(f, "{}", parts.join(", "))?;
                write!(f, "]")
            }
            // MatchData keeps its capture shape internally but drops it for display (compatible with the old flat representation).
            Type::Generic { base, .. } if base.as_str() == "MatchData" => write!(f, "MatchData"),
            Type::Generic { base, args } => {
                if args.is_empty() {
                    return write!(f, "{base}");
                }
                let parts: Vec<std::string::String> = args.iter().map(|t| t.to_string()).collect();
                write!(f, "{base}[{}]", parts.join(", "))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceLocation {
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamKind {
    Required,
    Optional,
    Rest,
    KeywordRequired,
    KeywordOptional,
    DoubleRest,
    Block,
}

/// A proc or lambda value. `params` holds the positional parameter types, `untyped` where
/// unknown; its length is the parameter count.
/// What kind of callable object a `Type::Proc` is. A `Method` or `UnboundMethod` keeps its
/// signature for calls but renders as its class, since RBS proc types accept only procs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CallableKind {
    #[default]
    Proc,
    Method,
    UnboundMethod,
}

#[derive(Debug, Clone)]
pub struct ProcType {
    pub params: Vec<Type>,
    pub return_type: Type,
    pub kind: CallableKind,
    /// True when the proc takes exactly `params` as required positional params.
    pub exact_params: bool,
    /// Source literals bind call arguments through a side table; ignored by equality.
    pub literal: Option<ProcLiteralId>,
}

impl ProcType {
    pub fn param_count(&self) -> usize {
        self.params.len()
    }

    pub fn map_types(&self, mut f: impl FnMut(&Type) -> Type) -> ProcType {
        ProcType {
            params: self.params.iter().map(&mut f).collect(),
            return_type: f(&self.return_type),
            kind: self.kind,
            exact_params: self.exact_params,
            literal: self.literal,
        }
    }

    pub fn with_return_type(&self, return_type: Type) -> ProcType {
        ProcType {
            params: self.params.clone(),
            return_type,
            kind: self.kind,
            exact_params: self.exact_params,
            literal: self.literal,
        }
    }

    fn key(&self) -> (&[Type], &Type, bool, CallableKind) {
        (
            &self.params,
            &self.return_type,
            self.exact_params,
            self.kind,
        )
    }
}

impl PartialEq for ProcType {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for ProcType {}

impl std::hash::Hash for ProcType {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

impl PartialOrd for ProcType {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ProcType {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let (pa, ra, ea, ka) = self.key();
        let (pb, rb, eb, kb) = other.key();
        ra.cmp(rb)
            .then(pa.len().cmp(&pb.len()))
            .then(ea.cmp(&eb))
            .then(ka.cmp(&kb))
            .then_with(|| pa.cmp(pb))
    }
}

/// Identifies a source proc literal within one analysis: the analysis's nonce in the high bits
/// and the literal's start offset in the low bits. Ids from other analyses never match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcLiteralId(std::num::NonZeroU64);

impl ProcLiteralId {
    pub fn new(analysis_nonce: std::num::NonZeroU32, offset: usize) -> Self {
        let offset = u32::try_from(offset).unwrap_or(u32::MAX);
        let packed = (u64::from(analysis_nonce.get()) << 32) | u64::from(offset);
        Self(std::num::NonZeroU64::new(packed).unwrap_or(std::num::NonZeroU64::MIN))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HoverBlockSig {
    pub params: Vec<Param>,
    pub return_type: Type,
    pub required: bool,
}

/// A declared type parameter of a method signature. Inference reads its uses as `untyped`;
/// only rendering keeps the name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TypeParamSig {
    pub name: std::string::String,
    pub upper_bound: Option<Type>,
    pub lower_bound: Option<Type>,
}

impl fmt::Display for TypeParamSig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        if let Some(bound) = &self.upper_bound {
            write!(f, " < {bound}")?;
        }
        if let Some(bound) = &self.lower_bound {
            write!(f, " > {bound}")?;
        }
        Ok(())
    }
}

/// Writes `[T, U < Bound] ` before a signature, or nothing.
pub fn write_type_params<W: std::fmt::Write>(
    writer: &mut W,
    type_params: &[TypeParamSig],
) -> fmt::Result {
    if type_params.is_empty() {
        return Ok(());
    }
    writer.write_char('[')?;
    for (index, param) in type_params.iter().enumerate() {
        if index > 0 {
            writer.write_str(", ")?;
        }
        write!(writer, "{param}")?;
    }
    writer.write_str("] ")
}

#[derive(Debug, Clone)]
pub struct MethodSig {
    pub name: std::string::String,
    pub type_params: Vec<TypeParamSig>,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub block: Option<HoverBlockSig>,
    pub sorbet_modifier_comments: Vec<std::string::String>,
    pub is_singleton: bool,
    pub rbs_annotated: bool,
    pub origin: MethodOrigin,
    pub overloads: Vec<OverloadSig>,
    pub loc: Option<SourceLocation>,
    // RBS has no `protected`, so private/protected both collapse to private.
    pub is_private: bool,
}

impl MethodSig {
    pub fn has_explicit_signature(&self) -> bool {
        self.origin.is_explicit_signature()
    }

    pub fn is_external_rbs_source(&self) -> bool {
        self.origin.is_external_rbs()
    }
}

/// Where a method's declaration came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MethodOrigin {
    /// A Ruby `def` (or attr) whose types come from body inference.
    #[default]
    RubySource,
    /// rbs-inline comments (`#:` / `# @rbs`) on a Ruby `def`.
    RbsInline,
    /// A Sorbet `sig` on a Ruby `def`.
    SorbetSig,
    /// A Sorbet `sig` loaded as an external declaration (an `.rbi` file).
    Rbi,
    /// A `.rbs` declaration.
    RbsFile,
    /// Generated by a plugin or framework DSL; kept out of the RBS output like external RBS.
    SyntheticDsl,
    /// Generated by a DSL call in Ruby source and rendered like source; a real definition
    /// replaces it.
    SourceDsl,
}

impl MethodOrigin {
    pub fn is_rbs_inline(self) -> bool {
        self == Self::RbsInline
    }

    pub fn is_sig(self) -> bool {
        matches!(self, Self::SorbetSig | Self::Rbi)
    }

    pub fn is_rbs_file_source(self) -> bool {
        matches!(self, Self::RbsFile | Self::Rbi | Self::SyntheticDsl)
    }

    /// A Ruby definition in user source, with or without an inline signature.
    pub fn is_user_source(self) -> bool {
        matches!(self, Self::RubySource | Self::RbsInline | Self::SorbetSig)
    }

    /// A hand-written external declaration (`.rbs` / `.rbi`), not a generated one.
    pub fn is_external_rbs(self) -> bool {
        matches!(self, Self::RbsFile | Self::Rbi)
    }

    pub fn is_synthetic_dsl(self) -> bool {
        matches!(self, Self::SyntheticDsl | Self::SourceDsl)
    }

    /// A signature written by hand: rbs-inline, a Sorbet `sig`, or a `.rbs` / `.rbi` file.
    pub fn is_explicit_signature(self) -> bool {
        matches!(
            self,
            Self::RbsInline | Self::SorbetSig | Self::Rbi | Self::RbsFile
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RubySource => "ruby_source",
            Self::RbsInline => "rbs_inline",
            Self::SorbetSig => "sorbet_sig",
            Self::Rbi => "rbi",
            Self::RbsFile => "rbs_file",
            Self::SyntheticDsl => "synthetic_dsl",
            Self::SourceDsl => "source_dsl",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OverloadSig {
    pub type_params: Vec<TypeParamSig>,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub block: Option<HoverBlockSig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HoverOverloadSig {
    pub params: Vec<Param>,
    pub return_type: Type,
    pub block: Option<HoverBlockSig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Param {
    pub name: std::string::String,
    pub param_type: Type,
    pub kind: ParamKind,
}

#[derive(Debug, Clone)]
pub struct ConstantSig {
    pub name: std::string::String,
    pub const_type: Type,
    /// Set when the constant names a class/module object and renders as an RBS alias declaration.
    pub alias_kind: Option<NamespaceAliasKind>,
    pub loc: Option<SourceLocation>,
    pub file_path: Option<std::string::String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NamespaceAliasKind {
    Class,
    Module,
}

impl NamespaceAliasKind {
    pub fn of(is_module: bool) -> Self {
        if is_module { Self::Module } else { Self::Class }
    }

    pub fn keyword(self) -> &'static str {
        match self {
            Self::Class => "class",
            Self::Module => "module",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClassInfo {
    pub name: std::string::String,
    pub type_params: Vec<std::string::String>,
    pub methods: Vec<MethodSig>,
    pub aliases: Vec<MethodAliasSig>,
    pub constants: Vec<ConstantSig>,
    pub sorbet_modifier_comments: Vec<std::string::String>,
    pub embedded_rbs: Vec<std::string::String>,
    pub superclass: Option<std::string::String>,
    pub mixins: Vec<(std::string::String, std::string::String)>,
    pub is_module: bool,
    pub loc: Option<SourceLocation>,
    pub file_path: Option<std::string::String>,
}

#[derive(Clone, Debug)]
pub struct MethodAliasSig {
    pub new_name: std::string::String,
    pub old_name: std::string::String,
    pub is_singleton: bool,
    pub loc: Option<SourceLocation>,
}

#[cfg(test)]
mod tests {
    use super::{MethodOrigin, RecordKey, Sym, Type};

    #[test]
    fn or_write_reader_compares_by_its_reader() {
        let reader = |method: &str| {
            Type::OrWriteReader(Box::new(Type::ReceiverMethodRef(
                Box::new(Type::Class(Sym::new("Post"))),
                Sym::new(method),
            )))
        };
        assert_eq!(reader("visibility"), reader("visibility"));
        assert_ne!(reader("visibility"), reader("state"));
        assert_eq!(
            reader("visibility").cmp(&reader("visibility")),
            std::cmp::Ordering::Equal
        );
        assert_ne!(
            reader("visibility").cmp(&reader("state")),
            std::cmp::Ordering::Equal
        );
        let merged = Type::from_type_vec(vec![reader("visibility"), reader("visibility")]);
        assert_eq!(merged, reader("visibility"));
    }

    /// Each origin keeps the meaning of the flag set it replaced:
    /// (rbs inline, sorbet sig, rbs file source, synthetic DSL source).
    #[test]
    fn method_origin_predicates_match_replaced_flags() {
        let cases = [
            (MethodOrigin::RubySource, (false, false, false, false)),
            (MethodOrigin::RbsInline, (true, false, false, false)),
            (MethodOrigin::SorbetSig, (false, true, false, false)),
            (MethodOrigin::Rbi, (false, true, true, false)),
            (MethodOrigin::RbsFile, (false, false, true, false)),
            (MethodOrigin::SyntheticDsl, (false, false, true, true)),
            (MethodOrigin::SourceDsl, (false, false, false, true)),
        ];
        for (origin, (inline, sig, file, synthetic)) in cases {
            assert_eq!(origin.is_rbs_inline(), inline, "{origin:?}");
            assert_eq!(origin.is_sig(), sig, "{origin:?}");
            assert_eq!(origin.is_rbs_file_source(), file, "{origin:?}");
            assert_eq!(origin.is_synthetic_dsl(), synthetic, "{origin:?}");
            assert_eq!(origin.is_user_source(), !file && !synthetic, "{origin:?}");
            assert_eq!(origin.is_external_rbs(), file && !synthetic, "{origin:?}");
            assert_eq!(
                origin.is_explicit_signature(),
                inline || sig || (file && !synthetic),
                "{origin:?}"
            );
        }
    }

    #[test]
    fn display_deduplicates_union_members() {
        let ty = Type::Union(vec![Type::Integer, Type::Integer, Type::String]);
        assert_eq!(ty.to_string(), "Integer | String");
    }

    #[test]
    fn display_collapses_unions_with_an_untyped_arm() {
        let ty = Type::Union(vec![Type::Nil, Type::String, Type::Untyped]);
        assert_eq!(ty.to_string(), "untyped");
        let nested = Type::Array(Some(Box::new(Type::Union(vec![
            Type::Integer,
            Type::MethodReturnRef("A".into(), "b".into()),
        ]))));
        assert_eq!(nested.to_string(), "Array[untyped]");
    }

    #[test]
    fn union_of_untyped_and_bot_stays_untyped() {
        // Don't narrow `untyped ∪ bot` down to bot.
        assert_eq!(Type::Untyped.union_with(Type::Bot), Type::Untyped);
        assert_eq!(
            Type::from_type_vec(vec![Type::Untyped, Type::Bot]),
            Type::Untyped
        );
        // bot alone, or merged with a concrete type, behaves as before.
        assert_eq!(Type::Bot.union_with(Type::Bot), Type::Bot);
        assert_eq!(
            Type::from_type_vec(vec![Type::String, Type::Bot]),
            Type::String
        );
    }

    #[test]
    fn display_deduplicates_intersection_members() {
        let ty = Type::Intersection(vec![Type::String, Type::String, Type::Untyped]);
        assert_eq!(ty.to_string(), "String & untyped");
    }

    #[test]
    fn display_renders_todo_distinct_from_untyped() {
        assert_eq!(Type::Todo.to_string(), "__todo__");
        assert_eq!(Type::Untyped.to_string(), "untyped");
    }

    #[test]
    fn display_normalizes_boolean_union_to_bool() {
        let ty = Type::Union(vec![Type::True, Type::False]);
        assert_eq!(ty.to_string(), "bool");
    }

    #[test]
    fn display_normalizes_nilable_boolean_union_to_bool_optional() {
        let ty = Type::Union(vec![Type::True, Type::False, Type::Nil]);
        assert_eq!(ty.to_string(), "bool?");
    }

    #[test]
    fn display_keeps_true_nil_union_explicit() {
        let ty = Type::Union(vec![Type::True, Type::Nil]);
        assert_eq!(ty.to_string(), "true | nil");
    }

    #[test]
    fn non_nil_projection_removes_only_nil() {
        assert_eq!(Type::project_non_nil(&Type::Nil), Type::Bot);
        assert_eq!(
            Type::project_non_nil(&Type::Union(vec![Type::String, Type::Nil])),
            Type::String
        );
        assert_eq!(
            Type::project_non_nil(&Type::Union(vec![Type::False, Type::Nil])),
            Type::False
        );
        assert_eq!(Type::project_non_nil(&Type::Bool), Type::Bool);
    }

    #[test]
    fn non_nil_projection_is_deferred_for_parameter_refs() {
        let param = Type::ParamRef(0);
        assert_eq!(
            Type::project_non_nil(&param),
            Type::NonNilProjection(Box::new(param))
        );

        let subject = Box::new(Type::Union(vec![Type::String, Type::Nil]));
        let key = RecordKey::Symbol("key".to_string());
        let deferred_refs = [
            Type::BlockReturnRef,
            Type::PatternIndexRef(subject.clone(), 0),
            Type::PatternRestRef(subject.clone()),
            Type::PatternTrailingRef(subject.clone(), 0),
            Type::PatternKeyRef(subject.clone(), Box::new(key.clone())),
            Type::PatternKeyRestRef(subject, vec![key].into_boxed_slice()),
        ];

        for deferred in deferred_refs {
            assert_eq!(
                Type::project_non_nil(&deferred),
                Type::NonNilProjection(Box::new(deferred))
            );
        }
    }

    #[test]
    fn from_type_vec_deduplicates_before_cardinality_cap() {
        let ty = Type::from_type_vec(vec![Type::String; Type::UNION_DEDUP_FLUSH_LIMIT + 1]);
        assert_eq!(ty, Type::String);
    }

    fn call(receiver: Type, method: &str) -> Type {
        Type::ReceiverMethodRef(Box::new(receiver), Sym::new(method))
    }

    fn safe_navigation_chain(links: usize) -> Type {
        (0..links).fold(Type::ParamRef(0), |receiver, _| {
            let result = call(receiver.clone(), "name");
            Type::deferred_safe_navigation(receiver, result)
        })
    }

    fn resolve_param(ty: &Type, param: &Type) -> Type {
        match ty {
            Type::ParamRef(0) => param.clone(),
            Type::ReceiverMethodRef(receiver, method) => {
                call(resolve_param(receiver, param), method.as_str())
            }
            Type::DeferredSafeNavigation(receiver, result) => {
                Type::resolve_safe_navigation(receiver, result, |part| resolve_param(part, param))
            }
            other => other.clone(),
        }
    }

    #[test]
    fn deferred_safe_navigation_holds_its_receiver_once() {
        assert_eq!(
            safe_navigation_chain(1),
            Type::DeferredSafeNavigation(
                Box::new(Type::ParamRef(0)),
                Box::new(call(Type::SafeNavigationReceiver, "name")),
            )
        );
        assert_eq!(
            safe_navigation_chain(64).deep_extra_bytes(),
            safe_navigation_chain(8).deep_extra_bytes() * 8
        );
    }

    #[test]
    fn safe_navigation_resolves_on_the_non_nil_receiver() {
        let item = Type::Class(Sym::new("Item"));
        let nilable = Type::from_type_vec(vec![item.clone(), Type::Nil]);
        let navigation = safe_navigation_chain(1);
        assert_eq!(
            resolve_param(&navigation, &item),
            call(item.clone(), "name")
        );
        assert_eq!(
            resolve_param(&navigation, &nilable),
            Type::from_type_vec(vec![call(item, "name"), Type::Nil])
        );
        assert_eq!(resolve_param(&navigation, &Type::Nil), Type::Nil);
    }

    #[test]
    fn safe_navigation_on_an_unknown_receiver_resolves_its_other_parts() {
        let receiver = Type::IvarRef(Sym::new("@item"));
        let result = Type::Tuple(vec![call(receiver.clone(), "name"), Type::ParamRef(0)]);
        let navigation = Type::deferred_safe_navigation(receiver.clone(), result);
        assert_eq!(
            resolve_param(&navigation, &Type::Integer),
            Type::DeferredSafeNavigation(
                Box::new(receiver),
                Box::new(Type::Tuple(vec![
                    call(Type::SafeNavigationReceiver, "name"),
                    Type::Integer
                ])),
            )
        );
    }

    #[test]
    fn nested_safe_navigation_result_names_its_own_receiver() {
        let outer = safe_navigation_chain(2);
        let Type::DeferredSafeNavigation(inner, result) = &outer else {
            panic!("{outer:?}");
        };
        assert_eq!(**inner, safe_navigation_chain(1));
        assert_eq!(
            result.with_safe_navigation_receiver(&Type::String),
            call(Type::String, "name")
        );
        // Writing the outer receiver back leaves the inner navigation's result alone.
        let wrapped = Type::Tuple(vec![Type::SafeNavigationReceiver, (**inner).clone()]);
        assert_eq!(
            wrapped.with_safe_navigation_receiver(&Type::String),
            Type::Tuple(vec![Type::String, (**inner).clone()])
        );
    }

    #[test]
    fn module_self_class_names_its_module_and_no_other_call_does() {
        let module = Sym::new("Tabled");
        assert_eq!(
            Type::module_self_class(module).module_self_class_owner(),
            Some(module)
        );
        let class_call = Type::ReceiverMethodRef(Box::new(Type::Class(module)), Sym::new("class"));
        assert_eq!(class_call.module_self_class_owner(), None);
        let chained =
            Type::ReceiverMethodRef(Box::new(Type::module_self_class(module)), Sym::new("name"));
        assert_eq!(chained.module_self_class_owner(), None);
    }

    #[test]
    fn type_slot_stays_within_32_bytes() {
        assert!(
            std::mem::size_of::<Type>() <= 32,
            "size_of::<Type>() = {}",
            std::mem::size_of::<Type>()
        );
    }
}
