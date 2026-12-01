//! `case` / `when` branches.

use crate::inference::*;

enum CaseClassRelation {
    Always,
    Possible(Type),
    Never,
}

impl<'a> InferenceEngine<'a> {
    /// Class targets of a `when` clause. A target is exact when the operand names the
    /// class itself. Any other `singleton(C)` value may be a subclass of C, and a union
    /// of singletons is only one of them, so such a match narrows the branch but does
    /// not prove the subject always matches.
    fn case_when_class_targets(
        &mut self,
        class_name: &str,
        when_node: &ruby_prism::WhenNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
    ) -> Option<Vec<CaseWhenClassTarget>> {
        let conditions = when_node.conditions();
        let mut targets: Vec<CaseWhenClassTarget> = Vec::new();
        for condition in conditions.iter() {
            let resolved = match condition {
                Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. } => {
                    let path = String::from_utf8_lossy(condition.location().as_slice());
                    self.resolve_constant_type_in_scope(&path, class_name)
                }
                _ if Self::cannot_evaluate_to_class(&condition) => return None,
                _ => self.infer_node_type(
                    class_name,
                    &condition,
                    parse_result,
                    &scope.fork_for_branch(),
                ),
            };
            let exact = Self::case_operand_names_class(&condition, &resolved);
            let resolved = match resolved {
                Type::Union(parts) => parts,
                single => vec![single],
            };
            for part in resolved {
                let Type::Singleton(target) = part else {
                    return None;
                };
                let target = target.to_string();
                self.ensure_class_available(&target);
                let target_data = self.registry.class_data_for(&target)?;
                if target_data.is_module || !target_data.has_type_substance() {
                    return None;
                }
                if !self.uses_standard_class_case_equality(&target) {
                    return None;
                }
                match targets.iter_mut().find(|existing| existing.name == target) {
                    Some(existing) => existing.exact |= exact,
                    None => targets.push(CaseWhenClassTarget {
                        name: target,
                        exact,
                    }),
                }
            }
        }
        (!targets.is_empty()).then_some(targets)
    }

    /// Whether a `when` operand is a constant that names the class it resolves to.
    pub(in crate::inference) fn case_operand_names_class(
        operand: &Node<'_>,
        resolved: &Type,
    ) -> bool {
        let (
            Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. },
            Type::Singleton(target),
        ) = (operand, resolved)
        else {
            return false;
        };
        let path = operand.location().as_slice();
        let operand_name = path.rsplit(|&byte| byte == b':').next().unwrap_or(path);
        target.rsplit("::").next().unwrap_or(target).as_bytes() == operand_name
    }

    pub(in crate::inference) fn type_has_singleton_part(ty: &Type) -> bool {
        match ty {
            Type::Singleton(_) => true,
            Type::Union(parts) => parts.iter().any(Self::type_has_singleton_part),
            _ => false,
        }
    }

    fn cannot_evaluate_to_class(node: &Node<'_>) -> bool {
        matches!(
            node,
            Node::NilNode { .. }
                | Node::TrueNode { .. }
                | Node::FalseNode { .. }
                | Node::IntegerNode { .. }
                | Node::FloatNode { .. }
                | Node::RationalNode { .. }
                | Node::ImaginaryNode { .. }
                | Node::StringNode { .. }
                | Node::InterpolatedStringNode { .. }
                | Node::XStringNode { .. }
                | Node::SymbolNode { .. }
                | Node::InterpolatedSymbolNode { .. }
                | Node::RegularExpressionNode { .. }
                | Node::InterpolatedRegularExpressionNode { .. }
                | Node::RangeNode { .. }
                | Node::ArrayNode { .. }
                | Node::HashNode { .. }
                | Node::LambdaNode { .. }
                | Node::SplatNode { .. }
        )
    }

    /// `when Foo` with a class defined later still proves something about the subject, so the
    /// branch must not pass on every argument the parameter receives.
    pub(in crate::inference) fn when_hides_param_type(
        &mut self,
        class_name: &str,
        when_node: &ruby_prism::WhenNode<'_>,
        subject: Option<&NarrowSubject>,
        scope: &Scope,
    ) -> bool {
        let Some(NarrowSubject::Local(name)) = subject else {
            return false;
        };
        scope.get(name).is_some_and(Self::type_contains_param_ref)
            && when_node.conditions().iter().any(|condition| {
                matches!(
                    condition,
                    Node::ConstantReadNode { .. } | Node::ConstantPathNode { .. }
                ) && match self.resolve_constant_type_in_scope(
                    &String::from_utf8_lossy(condition.location().as_slice()),
                    class_name,
                ) {
                    Type::Singleton(target) => self
                        .registry
                        .class_data_for(&target)
                        .is_none_or(|data| !data.has_type_substance()),
                    Type::Untyped => true,
                    _ => false,
                }
            })
    }

    pub(in crate::inference) fn is_closed_case_subject_type(ty: &Type) -> bool {
        match ty {
            Type::Union(parts) => {
                !parts.is_empty() && parts.iter().all(Self::is_closed_case_subject_type)
            }
            Type::Integer
            | Type::Float
            | Type::String
            | Type::Symbol
            | Type::Bool
            | Type::True
            | Type::False
            | Type::Nil
            | Type::LiteralInteger(_)
            | Type::LiteralFloat(_)
            | Type::LiteralString(_)
            | Type::LiteralSymbol(_)
            | Type::Array(_)
            | Type::Hash(_, _)
            | Type::Record(_)
            | Type::Class(_)
            | Type::Singleton(_)
            | Type::Tuple(_)
            | Type::Generic { .. } => true,
            _ => false,
        }
    }

    fn case_when_targets_type(targets: &[CaseWhenClassTarget]) -> Type {
        Type::from_type_vec_preserve_untyped(
            targets
                .iter()
                .map(|target| Type::Class(Sym::new(&target.name)))
                .collect(),
        )
    }

    fn case_class_relation(
        &mut self,
        subject_class: &str,
        subject_type: &Type,
        target_class: &str,
    ) -> CaseClassRelation {
        if matches!(subject_type, Type::Singleton(_)) {
            if subject_class == target_class {
                return CaseClassRelation::Never;
            }
            let Some(subject_is_module) = self
                .registry
                .class_data_for(subject_class)
                .map(|data| data.is_module)
            else {
                return CaseClassRelation::Possible(subject_type.clone());
            };
            let object_class = if subject_is_module { "Module" } else { "Class" };
            let standard_ancestors: &[&str] = match object_class {
                "Class" => &["Module", "Object", "BasicObject"],
                "Module" => &["Object", "BasicObject"],
                _ => &[],
            };
            return if target_class == object_class || standard_ancestors.contains(&target_class) {
                CaseClassRelation::Always
            } else {
                CaseClassRelation::Never
            };
        }
        if subject_class == target_class {
            return CaseClassRelation::Always;
        }
        self.ensure_class_available(subject_class);
        self.ensure_class_available(target_class);
        self.ensure_class_available("Object");
        let subject_ancestors = self.registry.ordered_ancestor_names(subject_class);
        if subject_ancestors
            .as_ref()
            .is_some_and(|names| names.iter().any(|name| name.as_ref() == target_class))
        {
            return CaseClassRelation::Always;
        }
        // `nil`, booleans, numbers and symbols are instances of exactly their class, so a class
        // outside its known ancestors never matches.
        if subject_ancestors.is_some()
            && matches!(
                subject_type,
                Type::Nil
                    | Type::True
                    | Type::False
                    | Type::Bool
                    | Type::Integer
                    | Type::Float
                    | Type::Symbol
                    | Type::LiteralInteger(_)
                    | Type::LiteralFloat(_)
                    | Type::LiteralSymbol(_)
            )
        {
            return CaseClassRelation::Never;
        }
        let target_ancestors = self.registry.ordered_ancestor_names(target_class);
        if target_ancestors
            .as_ref()
            .is_some_and(|names| names.iter().any(|name| name.as_ref() == subject_class))
        {
            return CaseClassRelation::Possible(Type::Class(Sym::new(target_class)));
        }
        if subject_ancestors.is_some() && target_ancestors.is_some() {
            CaseClassRelation::Never
        } else {
            CaseClassRelation::Possible(subject_type.clone())
        }
    }

    pub(in crate::inference) fn analyze_case_class_when(
        &mut self,
        subject_type: &Type,
        targets: &[CaseWhenClassTarget],
    ) -> Option<(Type, Type)> {
        if !Self::is_closed_case_subject_type(subject_type) {
            return None;
        }
        let subject_parts = match subject_type {
            Type::Union(parts) => parts.clone(),
            other => vec![other.clone()],
        };
        let mut branch_parts = Vec::new();
        let mut remaining_parts = Vec::new();
        for subject_part in subject_parts {
            let subject_class = self.type_to_class_name(&subject_part)?;
            let mut possible_matches = Vec::new();
            let mut always_matches = false;
            for target in targets {
                match self.case_class_relation(&subject_class, &subject_part, &target.name) {
                    CaseClassRelation::Always if !target.exact => {
                        possible_matches.push(subject_part.clone());
                    }
                    CaseClassRelation::Always => {
                        always_matches = true;
                        possible_matches.push(subject_part.clone());
                        break;
                    }
                    CaseClassRelation::Possible(narrowed) => possible_matches.push(narrowed),
                    CaseClassRelation::Never => {}
                }
            }
            branch_parts.extend(possible_matches);
            if !always_matches {
                remaining_parts.push(subject_part);
            }
        }
        let as_type = |parts: Vec<Type>| {
            let mut iter = parts.into_iter();
            match iter.next() {
                None => Type::Bot,
                Some(first) => match iter.next() {
                    None => first,
                    Some(second) => Type::from_type_vec_preserve_untyped(
                        std::iter::once(first)
                            .chain(std::iter::once(second))
                            .chain(iter)
                            .collect(),
                    ),
                },
            }
        };
        Some((as_type(branch_parts), as_type(remaining_parts)))
    }

    pub(in crate::inference) fn case_module_name_receiver(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        scope: &Scope,
    ) -> Option<CaseModuleNameNarrowing> {
        let call = predicate.as_call_node()?;
        if call.name().as_slice() != b"name" || call.arguments().is_some() || call.block().is_some()
        {
            return None;
        }
        let receiver = call.receiver()?;
        let local_name = Self::extract_local_var_name_in_scope(&receiver, scope)?;
        let receiver_type =
            self.resolve_narrowing_input_type(class_name, scope, scope.get(&local_name)?);
        let members = match &receiver_type {
            Type::Union(parts) => parts.as_slice(),
            _ => std::slice::from_ref(&receiver_type),
        };
        if members.is_empty() {
            return None;
        }

        if !self.module_name_is_standard(scope) {
            return None;
        }

        for member in members {
            let Type::Singleton(name) = member else {
                return None;
            };
            if name.is_empty() || self.registry.class_data_for(name).is_none() {
                return None;
            }
            if self.singleton_method_has_source_override(name, "name")
                || self.active_refinement_overrides_instance_method(name, "name", scope)
            {
                return None;
            }
            if self
                .registry
                .resolve_method_call_owners(name, "name", true)
                .first()
                .is_none_or(|(owner, is_singleton)| owner != "Module" || *is_singleton)
            {
                return None;
            }
        }

        CaseModuleNameNarrowing::new(local_name, receiver_type)
    }

    fn module_name_is_standard(&mut self, scope: &Scope) -> bool {
        self.ensure_class_available("Module");
        if self.instance_method_has_source_override("Module", "name")
            || self.active_refinement_overrides_instance_method("Module", "name", scope)
            || self.active_refinement_overrides_instance_method("Class", "name", scope)
        {
            return false;
        }
        self.registry
            .lookup_method_def("Module", "name", false)
            .is_some_and(|method| method.origin.is_rbs_file_source())
    }

    /// The subject of `case value.class.name` and its closed type.
    pub(in crate::inference) fn case_class_name_subject(
        &mut self,
        class_name: &str,
        predicate: &Node<'_>,
        scope: &Scope,
    ) -> Option<(NarrowSubject, Type)> {
        let name_call = predicate.as_call_node()?;
        let class_call = name_call.receiver()?.as_call_node()?;
        if name_call.name().as_slice() != b"name"
            || class_call.name().as_slice() != b"class"
            || name_call.arguments().is_some()
            || name_call.block().is_some()
            || class_call.arguments().is_some()
            || class_call.block().is_some()
        {
            return None;
        }
        let subject = Self::extract_narrow_subject_in_scope(&class_call.receiver()?, scope)?;
        if !matches!(
            subject,
            NarrowSubject::Local(_) | NarrowSubject::Ivar(_) | NarrowSubject::SelfMethod(_)
        ) {
            return None;
        }
        let subject_type = self.resolve_subject_input_type(class_name, scope, &subject)?;
        let subject_type = self.resolve_receiver_method_refs(&subject_type);
        if !self.module_name_is_standard(scope) {
            return None;
        }
        // A type still to be resolved can only lose `nil`, whose class is always `NilClass`.
        let members = if Self::is_closed_case_subject_type(&subject_type) {
            match &subject_type {
                Type::Union(parts) => parts.as_slice(),
                other => std::slice::from_ref(other),
            }
        } else {
            std::slice::from_ref(&Type::Nil)
        };
        for member in members {
            if matches!(member, Type::Singleton(_)) {
                return None;
            }
            let member_class = self.type_to_class_name(member)?;
            self.ensure_class_available(&member_class);
            if self
                .registry
                .resolve_method_call_owners(&member_class, "class", false)
                .first()
                .is_none_or(|(owner, is_singleton)| owner != "Kernel" || *is_singleton)
            {
                return None;
            }
        }
        Some((subject, subject_type))
    }

    /// A `when "Name"` branch of `case value.class.name` sees only the members whose class can
    /// be named `Name`: that class itself, or a parent of it. A member is dropped only when the
    /// named class's superclass chain is fully known, or the member has no subclasses (`nil`).
    pub(in crate::inference) fn case_class_name_branch_type(
        &mut self,
        subject_type: &Type,
        when_node: &ruby_prism::WhenNode<'_>,
    ) -> Option<Type> {
        let mut names = Vec::new();
        for condition in when_node.conditions().iter() {
            let string = condition.as_string_node()?;
            names.push(String::from_utf8_lossy(string.unescaped()).into_owned());
        }
        if !Self::is_closed_case_subject_type(subject_type) {
            return (!names.iter().any(|name| name == "NilClass"))
                .then(|| Type::project_non_nil(subject_type));
        }
        let chains: Vec<Option<Vec<String>>> = names
            .iter()
            .map(|name| {
                self.ensure_class_available(name);
                self.complete_superclass_chain(name)
            })
            .collect();
        let members = match subject_type {
            Type::Union(parts) => parts.as_slice(),
            other => std::slice::from_ref(other),
        };
        let mut matched = Vec::new();
        for member in members {
            let member_class = self.type_to_class_name(member)?;
            let exact_class = matches!(member, Type::Nil | Type::True | Type::False);
            for (name, chain) in names.iter().zip(&chains) {
                let kept = if member_class == *name {
                    Some(member.clone())
                } else if exact_class {
                    None
                } else {
                    match chain {
                        Some(chain) => chain
                            .contains(&member_class)
                            .then(|| Type::Class(Sym::new(name))),
                        None => Some(member.clone()),
                    }
                };
                matched.extend(kept);
            }
        }
        (!matched.is_empty()).then(|| Type::from_type_vec(matched))
    }

    pub(in crate::inference) fn case_when_branch_class_narrowing(
        &mut self,
        class_name: &str,
        when_node: &ruby_prism::WhenNode<'_>,
        parse_result: &ParseResult<'_>,
        scope: &Scope,
        remaining_subject_type: &mut Option<Type>,
    ) -> Option<Type> {
        if self.source_base_case_equality_override
            || self.external_has_user_base_case_equality_override()
        {
            *remaining_subject_type = None;
            return None;
        }
        if Self::when_matches_only_nil(when_node) {
            // `nil === value` holds only for `nil`.
            let subject_type = remaining_subject_type.take()?;
            let matched_type = if Self::type_contains_nil(&subject_type) {
                Type::Nil
            } else {
                Type::Bot
            };
            *remaining_subject_type = Some(Type::project_non_nil(&subject_type));
            return Some(matched_type);
        }
        if !self.case_when_narrowing_enabled {
            let has_active_method = self.active_method_body.is_some();
            let class_targets =
                self.case_when_class_targets(class_name, when_node, parse_result, scope);
            let initial_subject_type = remaining_subject_type.clone();
            let has_class_dispatch = class_targets.is_some();
            if let Some(active_method_body) = self.active_method_body.as_mut() {
                active_method_body.has_case_class_dispatch |= has_class_dispatch;
            }
            *remaining_subject_type = None;
            let can_keep_initial_type =
                !has_active_method || !self.defer_unresolved_body_call_sites;
            return match (class_targets, initial_subject_type.as_ref()) {
                (Some(targets), Some(subject_type)) => self
                    .analyze_case_class_when(subject_type, &targets)
                    .map(|(matched_type, remaining_type)| {
                        // A closed subject type is already final, so later branches can see what is left.
                        *remaining_subject_type = Some(remaining_type);
                        matched_type
                    }),
                (Some(targets), None) if can_keep_initial_type => {
                    Some(Self::case_when_targets_type(&targets))
                }
                (None, _) => None,
                _ => None,
            };
        }
        let Some(targets) =
            self.case_when_class_targets(class_name, when_node, parse_result, scope)
        else {
            if remaining_subject_type.is_some() {
                *remaining_subject_type = None;
            }
            return None;
        };
        let Some(subject_type) = remaining_subject_type.clone() else {
            return Some(Self::case_when_targets_type(&targets));
        };
        match self.analyze_case_class_when(&subject_type, &targets) {
            Some((matched_type, remaining_type)) => {
                *remaining_subject_type = Some(remaining_type);
                Some(matched_type)
            }
            None => {
                *remaining_subject_type = None;
                Some(Self::case_when_targets_type(&targets))
            }
        }
    }

    fn when_matches_only_nil(when_node: &ruby_prism::WhenNode<'_>) -> bool {
        let conditions = when_node.conditions();
        !conditions.is_empty()
            && conditions
                .iter()
                .all(|condition| matches!(condition, Node::NilNode { .. }))
    }

    pub(in crate::inference) fn extract_when_literal_type(
        when_node: &ruby_prism::WhenNode<'_>,
    ) -> Option<Type> {
        let conditions = when_node.conditions();
        let mut types: Vec<Type> = Vec::new();
        for cond in conditions.iter() {
            match &cond {
                Node::NilNode { .. } => types.push(Type::Nil),
                Node::TrueNode { .. } => types.push(Type::True),
                Node::FalseNode { .. } => types.push(Type::False),
                Node::IntegerNode { .. } => types.push(Type::Integer),
                Node::FloatNode { .. } => types.push(Type::Float),
                Node::StringNode { .. } | Node::InterpolatedStringNode { .. } => {
                    types.push(Type::String)
                }
                Node::SymbolNode { .. } | Node::InterpolatedSymbolNode { .. } => {
                    types.push(Type::Symbol)
                }
                Node::RegularExpressionNode { .. }
                | Node::InterpolatedRegularExpressionNode { .. } => types.push(Type::String),
                Node::RangeNode { .. } => {
                    let range_node = cond.as_range_node().expect("must be RangeNode");
                    let bound_ty = range_node
                        .left()
                        .as_ref()
                        .and_then(Self::literal_numeric_node_type)
                        .or_else(|| {
                            range_node
                                .right()
                                .as_ref()
                                .and_then(Self::literal_numeric_node_type)
                        })?;
                    types.push(bound_ty);
                }
                _ => return None,
            }
        }
        if types.is_empty() {
            None
        } else if types.len() == 1 {
            Some(types.into_iter().next().unwrap())
        } else {
            Some(Type::from_type_vec(types))
        }
    }

    pub(in crate::inference) fn extract_when_literal_singleton_type(
        when_node: &ruby_prism::WhenNode<'_>,
    ) -> Option<Type> {
        let conditions = when_node.conditions();
        let mut types = Vec::new();
        for cond in conditions.iter() {
            types.push(Self::literal_singleton_type_from_node(&cond)?);
        }
        if types.is_empty() {
            None
        } else {
            Some(Type::from_type_vec_preserve_untyped(types))
        }
    }

    fn literal_numeric_node_type(node: &Node<'_>) -> Option<Type> {
        match node {
            Node::IntegerNode { .. } => Some(Type::Integer),
            Node::FloatNode { .. } => Some(Type::Float),
            _ => None,
        }
    }

    pub(in crate::inference) fn widened_static_literal_node_type(node: &Node<'_>) -> Option<Type> {
        match node {
            Node::NilNode { .. } => Some(Type::Nil),
            Node::TrueNode { .. } | Node::FalseNode { .. } => Some(Type::Bool),
            Node::IntegerNode { .. } => Some(Type::Integer),
            Node::FloatNode { .. } => Some(Type::Float),
            Node::StringNode { .. } | Node::InterpolatedStringNode { .. } => Some(Type::String),
            Node::SymbolNode { .. } | Node::InterpolatedSymbolNode { .. } => Some(Type::Symbol),
            _ => None,
        }
    }

    pub(in crate::inference) fn literal_singleton_type_from_node(node: &Node<'_>) -> Option<Type> {
        match node {
            Node::NilNode { .. } => Some(Type::Nil),
            Node::TrueNode { .. } => Some(Type::True),
            Node::FalseNode { .. } => Some(Type::False),
            Node::IntegerNode { .. } => {
                let n = node.as_integer_node().expect("must be IntegerNode");
                let integer = n.value();
                let (negative, digits) = integer.to_u32_digits();
                Some(Self::literal_integer_type_from_digits(negative, digits))
            }
            Node::FloatNode { .. } => {
                let n = node.as_float_node().expect("must be FloatNode");
                let v = n.value();
                Some(Type::LiteralFloat(
                    if v.fract() == 0.0 && !v.is_infinite() && !v.is_nan() {
                        format!("{:.1}", v)
                    } else {
                        format!("{}", v)
                    },
                ))
            }
            Node::StringNode { .. } => {
                let n = node.as_string_node().expect("must be StringNode");
                Some(Type::LiteralString(
                    std::string::String::from_utf8_lossy(n.unescaped()).to_string(),
                ))
            }
            Node::SymbolNode { .. } => {
                let n = node.as_symbol_node().expect("must be SymbolNode");
                Some(Type::LiteralSymbol(Sym::new(
                    std::string::String::from_utf8_lossy(n.unescaped()),
                )))
            }
            _ => None,
        }
    }
}
