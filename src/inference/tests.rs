use super::*;

#[test]
fn method_name_in_source_counts_only_as_a_self_call() {
    let found = |source: &str| {
        InferenceEngine::source_slice_may_contain_constant_name(
            source.as_bytes(),
            0,
            source.len(),
            "methods",
        )
    };
    assert!(found("methods.size"));
    assert!(found("self.methods"));
    assert!(!found("@methods[name]"));
    assert!(!found("$methods"));
    assert!(!found("obj.methods"));
    assert!(!found(":methods"));
}

#[test]
fn primitive_flow_overlap_preserves_ambiguous_values() {
    let string_literal = Type::LiteralString("text".to_owned());
    let left_symbol = Type::LiteralSymbol(Sym::new("left"));
    let right_symbol = Type::LiteralSymbol(Sym::new("right"));

    assert!(primitive_flow_types_may_overlap(
        &Type::String,
        &string_literal
    ));
    assert!(!primitive_flow_types_may_overlap(
        &Type::Integer,
        &Type::String
    ));
    assert!(!primitive_flow_types_may_overlap(
        &left_symbol,
        &right_symbol
    ));
    assert!(primitive_flow_types_may_overlap(
        &Type::LiteralFloat("1.0".to_owned()),
        &Type::LiteralFloat("1.00".to_owned()),
    ));
    assert!(!has_disjoint_primitive_flow_types(
        &Type::Class(Sym::new("Parent")),
        &Type::Class(Sym::new("Child")),
    ));
}

#[test]
fn numeric_case_override_metadata_disables_literal_narrowing() {
    let core_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = LazyRbsLoader::new(core_dir);
    let mut external_registry = TypeRegistry::new();
    external_registry.record_source_case_equality_overrides(false, true, false);
    let target = Type::LiteralInteger(1);
    let subject = Type::LiteralInteger(2);

    let mut standard_engine = InferenceEngine::new();
    standard_engine.set_lazy_loader(&loader);
    assert_eq!(
        standard_engine.static_case_equality_result(&target, Some(&subject)),
        (Some(false), true),
    );

    let mut overridden_engine = InferenceEngine::new();
    overridden_engine.set_lazy_loader(&loader);
    overridden_engine.set_external_rbs(&external_registry);
    assert_eq!(
        overridden_engine.static_case_equality_result(&target, Some(&subject)),
        (None, false),
    );
}

#[test]
fn class_case_override_metadata_does_not_disable_numeric_literal_narrowing() {
    let core_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = LazyRbsLoader::new(core_dir);
    let mut external_registry = TypeRegistry::new();
    external_registry.record_source_case_equality_overrides(true, false, false);
    let target = Type::LiteralInteger(1);
    let subject = Type::LiteralInteger(2);

    let mut engine = InferenceEngine::new();
    engine.set_lazy_loader(&loader);
    engine.set_external_rbs(&external_registry);
    assert_eq!(
        engine.static_case_equality_result(&target, Some(&subject)),
        (Some(false), true),
    );
}

#[test]
fn re_inferring_proc_literals_does_not_grow_the_signature_table() {
    let source = "first = ->(a, b = 1) { b }\nsecond = proc { |x| x }\nfirst.call(1)\n";
    let parse_result = ruby_prism::parse(source.as_bytes());
    let program = parse_result.node().as_program_node().expect("program");
    let mut engine = InferenceEngine::new();
    let mut ids = Vec::new();
    for _ in 0..3 {
        let mut scope = Scope::default();
        for node in program.statements().body().iter() {
            let ty = engine.infer_node_type("Object", &node, &parse_result, &scope);
            if let Type::Proc(proc_type) = &ty
                && let Some(id) = proc_type.literal
            {
                ids.push(id);
            }
            engine.process_statement("Object", &node, &parse_result, &mut scope);
        }
        assert_eq!(engine.proc_literals.len(), 2);
    }
    assert!(!ids.is_empty());
    let mut other = InferenceEngine::new();
    let first = program.statements().body().iter().next().expect("first");
    let Type::Proc(proc_type) =
        other.infer_node_type("Object", &first, &parse_result, &Scope::default())
    else {
        panic!("expected a proc literal");
    };
    let other_id = proc_type.literal.expect("expected a proc literal");
    assert!(
        !ids.contains(&other_id),
        "ids from another analysis must not match"
    );
}

#[test]
fn only_stable_call_results_are_tracked_as_local_ivar_facts() {
    let source = concat!(
        "@value = Factory.build\n",
        "@value = nil\n",
        "@copy = defaults.dup\n",
        "@arg_copy = defaults.dup(flag)\n",
        "@block_copy = defaults.dup { nil }\n",
        "@literal = [1, nil].compact\n",
        "@negated = !@flag\n",
    );
    let parse_result = ruby_prism::parse(source.as_bytes());
    let program = parse_result.node().as_program_node().expect("program");
    let mut nodes = program.statements().body().iter();
    let call_assignment = nodes.next().expect("call assignment");
    let call_value = call_assignment
        .as_instance_variable_write_node()
        .expect("instance variable write")
        .value();
    let literal_assignment = nodes.next().expect("literal assignment");
    let literal_value = literal_assignment
        .as_instance_variable_write_node()
        .expect("instance variable write")
        .value();
    let dup_assignment = nodes.next().expect("dup assignment");
    let dup_value = dup_assignment
        .as_instance_variable_write_node()
        .expect("instance variable write")
        .value();
    let arg_dup_assignment = nodes.next().expect("argument dup assignment");
    let arg_dup_value = arg_dup_assignment
        .as_instance_variable_write_node()
        .expect("instance variable write")
        .value();
    let block_dup_assignment = nodes.next().expect("block dup assignment");
    let block_dup_value = block_dup_assignment
        .as_instance_variable_write_node()
        .expect("instance variable write")
        .value();

    assert!(matches!(call_value, Node::CallNode { .. }));
    // A single object result is the value just written, whatever the call's arguments.
    assert!(InferenceEngine::can_track_ivar_write_locally(
        &call_value,
        &Type::Class(Sym::new("Factory")),
    ));
    assert!(!InferenceEngine::can_track_ivar_write_locally(
        &call_value,
        &Type::Union(vec![Type::Class(Sym::new("Factory")), Type::Nil]),
    ));
    assert!(!InferenceEngine::can_track_ivar_write_locally(
        &call_value,
        &Type::Integer,
    ));
    assert!(!InferenceEngine::can_track_ivar_write_locally(
        &call_value,
        &Type::MethodReturnRef(Sym::new("Factory"), Sym::new("build")),
    ));
    assert!(InferenceEngine::can_track_ivar_write_locally(
        &literal_value,
        &Type::Nil,
    ));
    assert!(InferenceEngine::can_track_ivar_write_locally(
        &call_value,
        &Type::Nil,
    ));
    assert!(InferenceEngine::can_track_ivar_write_locally(
        &dup_value,
        &Type::Class(Sym::new("Hash")),
    ));
    assert!(!InferenceEngine::can_track_ivar_write_locally(
        &dup_value,
        &Type::Union(vec![Type::Class(Sym::new("Hash")), Type::Nil]),
    ));
    assert!(!InferenceEngine::can_track_ivar_write_locally(
        &arg_dup_value,
        &Type::String,
    ));
    assert!(!InferenceEngine::can_track_ivar_write_locally(
        &block_dup_value,
        &Type::String,
    ));
    let literal_value = nodes
        .next()
        .and_then(|node| node.as_instance_variable_write_node())
        .expect("literal receiver call")
        .value();
    assert!(InferenceEngine::can_track_ivar_write_locally(
        &literal_value,
        &Type::Array(Some(Box::new(Type::Integer))),
    ));
    let negated_value = nodes
        .next()
        .and_then(|node| node.as_instance_variable_write_node())
        .expect("ivar receiver call")
        .value();
    assert!(!InferenceEngine::can_track_ivar_write_locally(
        &negated_value,
        &Type::True,
    ));
}

#[test]
fn local_alias_writes_and_removals_invalidate_correlations() {
    let mut scope = Scope {
        exclusive_local_alts: Some(Arc::new(CorrelatedWorlds {
            names: vec!["subject".to_owned()],
            worlds: vec![vec![Type::Integer], vec![Type::String]],
        })),
        ..Scope::default()
    };

    scope.set_alias(
        "subject",
        AliasTarget::Local("source".to_owned()),
        Type::String,
    );
    assert!(scope.exclusive_local_alts.is_none());

    let mut scope = Scope {
        exclusive_local_alts: Some(Arc::new(CorrelatedWorlds {
            names: vec!["subject".to_owned()],
            worlds: vec![vec![Type::Integer], vec![Type::String]],
        })),
        ..Scope::default()
    };
    let names = HashSet::from(["subject".to_owned()]);
    scope.remove_locals(&names);
    assert!(scope.exclusive_local_alts.is_none());
}

#[test]
fn parse_type_string_tolerates_malformed_generics_and_literals() {
    // Half-typed type strings (open generic, lone quote) used to slice past the string end; they must degrade gracefully instead of panicking.
    for s in [
        "Array[",
        "Hash[",
        "Array[Integer",
        "Hash[String,",
        "\"",
        "[",
        "Foo[",
        "Array[Hash[",
        ":",
    ] {
        let _ = InferenceEngine::parse_type_string(s);
        let _ = InferenceEngine::parse_literal_string_type(s);
    }
    assert_eq!(
        InferenceEngine::parse_type_string("Array[Integer]"),
        Type::Array(Some(Box::new(Type::Integer)))
    );
    assert_eq!(
        InferenceEngine::parse_type_string("\"x\""),
        Type::LiteralString("x".to_string())
    );
}

#[test]
fn rbs_return_gate_prefers_user_zip_return_over_stdlib_refinement() {
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let mut user_rbs = TypeRegistry::new();
    crate::rbs::import::load_rbs_string(
        "class Array\n  def zip: (Array[untyped] other) -> Symbol\nend\n",
        &mut user_rbs,
    );
    let mut engine = InferenceEngine::new();
    engine.pre_load_rbs(&user_rbs);
    engine.set_lazy_loader(&loader);

    let refined = Type::Array(Some(Box::new(Type::Tuple(vec![
        Type::LiteralInteger(1),
        Type::LiteralInteger(2).union_with(Type::Nil),
    ]))));

    assert!(!engine.rbs_return_allows_refined_result(
        &Type::Tuple(vec![Type::LiteralInteger(1)]),
        "zip",
        &[Type::Tuple(vec![Type::LiteralInteger(2)])],
        &refined,
    ));
}

#[test]
fn no_block_generic_prefers_user_zip_return_over_stdlib_generic() {
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let mut user_rbs = TypeRegistry::new();
    crate::rbs::import::load_rbs_string(
        "class Array\n  def zip: (Array[untyped] other, *Array[untyped] others) -> Symbol\nend\n",
        &mut user_rbs,
    );
    let mut engine = InferenceEngine::new();
    engine.pre_load_rbs(&user_rbs);
    engine.set_lazy_loader(&loader);

    let result = engine.resolve_no_block_generic(
        &Type::Tuple(vec![Type::LiteralInteger(1)]),
        "zip",
        1,
        &[Type::Tuple(vec![Type::LiteralInteger(2)])],
        &HashMap::new(),
    );

    assert_eq!(result, Some(Type::Symbol));
}

#[test]
fn hover_overload_uses_generic_ancestor_type_args() {
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let mut user_rbs = TypeRegistry::new();
    crate::rbs::import::load_rbs_string(
        r#"
class RbsHoverParent[T]
  def value: -> T
end

class RbsHoverStringChild < RbsHoverParent[String]
end
"#,
        &mut user_rbs,
    );

    let hover = crate::analysis::hover_at(
        "RbsHoverStringChild.new.value\n",
        Some(&user_rbs),
        &loader,
        "hover.rb",
        1,
        25,
    )
    .expect("value hover");

    assert_eq!(hover.name, "value");
    assert_eq!(hover.ty, Type::String);
    let display = hover.display_rbs.expect("hover display");
    assert!(
        display.contains("-> String"),
        "expected concrete owner type var in hover display, got: {display}"
    );
}

#[test]
fn namespaced_time_timeout_interface_matches_numeric_values() {
    let rbs_type = rbs_ir::RbsType::from(
        &rbs_sys::parse_type("Time::_Timeout").expect("parse Time::_Timeout"),
    );

    assert!(InferenceEngine::rbs_type_structurally_matches(
        &rbs_type,
        &Type::LiteralInteger(1)
    ));
    assert!(InferenceEngine::rbs_type_structurally_matches(
        &rbs_type,
        &Type::LiteralFloat("1.5".to_string())
    ));
    assert!(InferenceEngine::rbs_type_structurally_matches(
        &rbs_type,
        &Type::Class(Sym::new("Rational"))
    ));
    assert!(!InferenceEngine::rbs_type_structurally_matches(
        &rbs_type,
        &Type::LiteralString("1".to_string())
    ));
}

#[test]
fn kernel_sleep_uses_namespaced_timeout_interface_overload() {
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry = crate::parser::analyze_source_with_lazy_rbs(
        "class Timer\n  def wait\n    sleep(1)\n  end\nend\n",
        None,
        &loader,
    );

    assert_eq!(
        registry.lookup_method_return_type("Timer", "wait"),
        Some(Type::Integer)
    );
}

#[test]
fn test_offset_to_location() {
    let src = b"class A\n  def foo\n  end\nend\n";
    assert_eq!(
        offset_to_location(src, 0),
        SourceLocation { line: 1, column: 0 }
    );
    assert_eq!(
        offset_to_location(src, 5),
        SourceLocation { line: 1, column: 5 }
    );
    assert_eq!(
        offset_to_location(src, 10),
        SourceLocation { line: 2, column: 2 }
    );
    assert_eq!(
        offset_to_location(src, 12),
        SourceLocation { line: 2, column: 4 }
    );
}

#[test]
fn test_method_location_recorded() {
    let source = "class A\n  def foo\n    42\n  end\nend\n";
    let registry = crate::parser::analyze_source(source);
    let classes = registry.build_classes();
    let a = classes.iter().find(|c| c.name == "A").expect("A class");
    let foo = a
        .methods
        .iter()
        .find(|m| m.name == "foo")
        .expect("foo method");
    let loc = foo.loc.expect("method should have location");
    assert_eq!(loc.line, 2);
    assert_eq!(loc.column, 2);
}

#[test]
fn test_class_location_recorded() {
    let source = "class A\n  def foo\n  end\nend\n";
    let registry = crate::parser::analyze_source(source);
    let classes = registry.build_classes();
    let a = classes.iter().find(|c| c.name == "A").expect("A class");
    let loc = a.loc.expect("class should have location");
    assert_eq!(loc.line, 1);
    assert_eq!(loc.column, 0);
}

#[test]
fn absolute_path_class_inside_module_registers_at_top_level() {
    let source = "module M\n  class ::Top\n    def t = 1\n  end\nend\n";
    let registry = crate::parser::analyze_source(source);
    let classes = registry.build_classes();
    assert!(
        classes.iter().any(|c| c.name == "Top"),
        "Top should be registered at top level"
    );
    assert!(
        !classes.iter().any(|c| c.name == "M::Top"),
        "M::Top must not be registered"
    );
    let top = classes.iter().find(|c| c.name == "Top").expect("Top class");
    assert!(
        top.methods.iter().any(|m| m.name == "t"),
        "Top#t should be recorded on the top-level class"
    );
}

#[test]
fn large_static_hash_literal_widens_to_generic_hash() {
    let entries = (0..=InferenceEngine::MAX_PRECISE_RECORD_LITERAL_FIELDS)
        .map(|idx| format!("\".k{idx}\" => \"v{idx}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!("def mime = {{{entries}}}");
    let registry = crate::parser::analyze_source(&source);
    let ret = registry
        .lookup_method_return_type_direct("Object", "mime")
        .expect("mime return type");
    assert_eq!(
        ret,
        Type::Hash(Some(Box::new(Type::String)), Some(Box::new(Type::String)))
    );
}

#[test]
fn context_free_cache_infers_static_nested_shapes_without_hover_snapshots() {
    let source = r#"[1, { :kind => :ok, "value" => "x" }]"#;
    let parse_result = ruby_prism::parse(source.as_bytes());
    let root = parse_result.node();
    let program = root.as_program_node().expect("program");
    let node = program
        .statements()
        .body()
        .iter()
        .next()
        .expect("expression");
    let mut engine = InferenceEngine::new();
    engine.set_record_hover_snapshots(false);

    let ty = engine.infer_node_type("Object", &node, &parse_result, &Scope::default());

    assert_eq!(
        ty,
        Type::Tuple(vec![
            Type::LiteralInteger(1),
            Type::Record(vec![
                RecordField {
                    key: RecordKey::Symbol("kind".to_string()),
                    value: Type::LiteralSymbol(Sym::new("ok")),
                    optional: false,
                },
                RecordField {
                    key: RecordKey::String("value".to_string()),
                    value: Type::LiteralString("x".to_string()),
                    optional: false,
                },
            ]),
        ])
    );
    assert_eq!(engine.context_free_type_cache.len(), 1);
    assert_eq!(engine.var_snapshots.len(), 0);
}

#[test]
fn context_free_cache_is_skipped_when_hover_snapshots_are_recorded() {
    let source = "1";
    let parse_result = ruby_prism::parse(source.as_bytes());
    let root = parse_result.node();
    let program = root.as_program_node().expect("program");
    let node = program
        .statements()
        .body()
        .iter()
        .next()
        .expect("expression");
    let mut engine = InferenceEngine::new();

    let ty = engine.infer_node_type("Object", &node, &parse_result, &Scope::default());

    assert_eq!(ty, Type::LiteralInteger(1));
    assert!(engine.context_free_type_cache.is_empty());
    assert_eq!(engine.var_snapshots.len(), 1);
}

#[test]
fn context_free_cache_skips_hash_value_omission() {
    let source = "{x:}";
    let parse_result = ruby_prism::parse(source.as_bytes());
    let root = parse_result.node();
    let program = root.as_program_node().expect("program");
    let node = program
        .statements()
        .body()
        .iter()
        .next()
        .expect("expression");
    let mut engine = InferenceEngine::new();
    engine.set_record_hover_snapshots(false);

    assert_eq!(engine.context_free_node_type_cached(&node), None);
}

#[test]
fn receiver_ref_resolution_reuses_and_clears_scratch_maps() {
    let mut engine = InferenceEngine::new();
    let ty = Type::ReceiverMethodRef(
        Box::new(Type::Class(Sym::new("Missing"))),
        Sym::new("value"),
    );

    let resolved = engine.resolve_receiver_method_refs(&ty);

    assert_eq!(resolved, ty);
    assert!(engine.receiver_ref_memo_scratch.is_empty());
    assert!(engine.receiver_ref_visiting_scratch.is_empty());
    assert!(engine.receiver_ref_memo_scratch.capacity() > 0);
}

#[test]
fn receiver_ref_resolution_preserves_untyped_union_members() {
    let mut engine = InferenceEngine::new();
    let union = Type::Union(vec![Type::False, Type::Untyped]);
    let truthy = Type::TruthyProjection(Box::new(union.clone()));
    let falsy = Type::FalsyProjection(Box::new(union.clone()));
    let mut memo = FxHashMap::default();
    let mut visiting = FxHashSet::default();

    let resolved =
        engine.resolve_receiver_method_refs_depth(&union, 0, &mut memo, &mut visiting, false);
    assert_eq!(resolved, Type::False);

    let resolved =
        engine.resolve_receiver_method_refs_depth(&truthy, 0, &mut memo, &mut visiting, false);
    assert_eq!(resolved, Type::Untyped);
    assert_eq!(
        engine.resolve_receiver_method_refs_depth(&falsy, 0, &mut memo, &mut visiting, false,),
        Type::from_type_vec_preserve_untyped(vec![Type::False, Type::Untyped])
    );
}
#[test]
fn deferred_block_receiver_tracking_requires_method_refs() {
    let method_return_ref = Type::MethodReturnRef(Sym::new("Source"), Sym::new("items"));
    let receiver_method_ref =
        Type::ReceiverMethodRef(Box::new(Type::Class(Sym::new("Source"))), Sym::new("items"));
    let ivar_ref = Type::IvarRef(Sym::new("@items"));
    assert!(InferenceEngine::type_contains_receiver_resolution_ref(
        &method_return_ref
    ));
    assert!(InferenceEngine::type_contains_receiver_resolution_ref(
        &receiver_method_ref
    ));
    assert!(InferenceEngine::type_contains_receiver_resolution_ref(
        &Type::Tuple(vec![
            Type::Array(Some(Box::new(receiver_method_ref.clone()))),
            Type::Integer,
        ])
    ));
    assert!(!InferenceEngine::type_contains_receiver_resolution_ref(
        &ivar_ref
    ));
    assert!(!InferenceEngine::type_contains_receiver_resolution_ref(
        &Type::Array(Some(Box::new(ivar_ref.clone())))
    ));

    let mut engine = InferenceEngine::new();
    let (resolved, has_deferred_candidate) =
        engine.resolve_receiver_method_refs_with_deferred_candidate(&receiver_method_ref);
    assert_eq!(
        resolved,
        engine.resolve_receiver_method_refs(&receiver_method_ref)
    );
    assert!(has_deferred_candidate);

    let (resolved, has_deferred_candidate) =
        engine.resolve_receiver_method_refs_with_deferred_candidate(&ivar_ref);
    assert_eq!(resolved, ivar_ref);
    assert!(!has_deferred_candidate);
}

#[test]
fn test_file_path_recorded() {
    let source = "class A\n  def foo\n  end\nend\n";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "app/models/a.rb");
    let classes = registry.build_classes();
    let a = classes.iter().find(|c| c.name == "A").expect("A class");
    assert_eq!(a.file_path.as_deref(), Some("app/models/a.rb"));
}

#[test]
fn test_methods_for_file() {
    let source = "class A\n  def foo\n    42\n  end\n  def bar\n    \"x\"\n  end\nend\n";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "app/models/a.rb");
    let methods = registry.methods_for_file("app/models/a.rb");
    assert_eq!(methods.len(), 2);
    assert_eq!(methods[0].1.name, "foo");
    assert_eq!(methods[1].1.name, "bar");
    assert!(methods[0].1.loc.unwrap().line < methods[1].1.loc.unwrap().line);
}

#[test]
fn test_top_level_methods_are_not_retained_as_file_local_facts() {
    let source = "def foo\n  42\nend\n";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let mut registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "app/foo.rb");

    assert_eq!(registry.methods_for_file("app/foo.rb").len(), 1);

    registry.retain_file_facts("app/foo.rb");

    assert!(registry.methods_for_file("app/foo.rb").is_empty());
}

#[test]
fn test_methods_for_file_respects_rbs_comment_on_memoize_def() {
    let source = concat!(
        "class A\n",
        "  #: () -> String\n",
        "  memoize def target_users\n",
        "    \"x\"\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "app/models/a.rb");
    let (_class_name, method) = registry
        .methods_for_file("app/models/a.rb")
        .into_iter()
        .find(|(_, method)| method.name == "target_users")
        .expect("target_users method");
    assert!(method.origin.is_rbs_inline());
    assert_eq!(method.return_type.widen().to_string(), "String");
}

#[test]
fn test_methods_for_file_collects_public_def_wrapper() {
    let source = "class A\n  public def shown\n    1\n  end\nend\n";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "app/models/a.rb");
    let (_class_name, method) = registry
        .methods_for_file("app/models/a.rb")
        .into_iter()
        .find(|(_, method)| method.name == "shown")
        .expect("shown method");
    assert_eq!(method.return_type.widen().to_string(), "Integer");
}

#[test]
fn test_methods_for_file_collects_private_class_method_def_wrapper() {
    let source = concat!(
        "class A\n",
        "  private_class_method def self.secret_class_method\n",
        "    \"secret\"\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "app/models/a.rb");
    let (_class_name, method) = registry
        .methods_for_file("app/models/a.rb")
        .into_iter()
        .find(|(_, method)| method.name == "secret_class_method")
        .expect("secret_class_method method");
    assert!(method.is_singleton);
    assert_eq!(method.return_type.widen().to_string(), "String");
}

fn analyze_visibility_registry(source: &str) -> TypeRegistry {
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    crate::parser::analyze_source_with_file_path(source, None, &loader, "scenario.rb")
}

#[test]
fn visibility_collects_bare_private_section_for_instance_methods() {
    let source = concat!(
        "class A\n",
        "  def visible = 1\n",
        "  private\n",
        "  def hidden = 2\n",
        "  public\n",
        "  def visible_again = 3\n",
        "end\n",
    );
    let registry = analyze_visibility_registry(source);
    assert_eq!(registry.method_visibility("A", "visible", false), None);
    assert_eq!(
        registry.method_visibility("A", "hidden", false),
        Some(Visibility::Private)
    );
    assert_eq!(
        registry.method_visibility("A", "visible_again", false),
        None
    );
}

#[test]
fn visibility_collects_protected_section() {
    let source = concat!("class A\n", "  protected\n", "  def guarded = 1\n", "end\n");
    let registry = analyze_visibility_registry(source);
    assert_eq!(
        registry.method_visibility("A", "guarded", false),
        Some(Visibility::Protected)
    );
}

#[test]
fn visibility_collects_private_def_wrapper() {
    let source = concat!(
        "class A\n",
        "  private def secret = 1\n",
        "  def shown = 2\n",
        "end\n",
    );
    let registry = analyze_visibility_registry(source);
    assert_eq!(
        registry.method_visibility("A", "secret", false),
        Some(Visibility::Private)
    );
    assert_eq!(registry.method_visibility("A", "shown", false), None);
}

#[test]
fn visibility_collects_private_symbol_including_forward_reference() {
    let source = concat!(
        "class A\n",
        "  private :later\n",
        "  def later = 1\n",
        "  def now = 2\n",
        "  private :now\n",
        "end\n",
    );
    let registry = analyze_visibility_registry(source);
    assert_eq!(
        registry.method_visibility("A", "later", false),
        Some(Visibility::Private)
    );
    assert_eq!(
        registry.method_visibility("A", "now", false),
        Some(Visibility::Private)
    );
}

#[test]
fn visibility_collects_private_class_method_forms() {
    let source = concat!(
        "class A\n",
        "  private_class_method def self.secret = 1\n",
        "  def self.other = 2\n",
        "  private_class_method :other\n",
        "  def self.shown = 3\n",
        "end\n",
    );
    let registry = analyze_visibility_registry(source);
    assert_eq!(
        registry.method_visibility("A", "secret", true),
        Some(Visibility::Private)
    );
    assert_eq!(
        registry.method_visibility("A", "other", true),
        Some(Visibility::Private)
    );
    assert_eq!(registry.method_visibility("A", "shown", true), None);
}

#[test]
fn visibility_private_def_self_singleton_uses_singleton_key() {
    let source = concat!(
        "class A\n",
        "  private def self.secret = 1\n",
        "  def self.shown = 2\n",
        "end\n",
    );
    let registry = analyze_visibility_registry(source);
    assert_eq!(
        registry.method_visibility("A", "secret", true),
        Some(Visibility::Private)
    );
    assert_eq!(registry.method_visibility("A", "secret", false), None);
    assert_eq!(registry.method_visibility("A", "shown", true), None);
}

#[test]
fn visibility_does_not_interfere_with_module_function() {
    let source = concat!(
        "module M\n",
        "  private\n",
        "  module_function\n",
        "  def helper = 1\n",
        "end\n",
    );
    let registry = analyze_visibility_registry(source);
    assert_eq!(registry.method_visibility("M", "helper", false), None);
    assert_eq!(registry.method_visibility("M", "helper", true), None);
}

#[test]
fn visibility_inside_class_self_block_uses_singleton_key() {
    let source = concat!(
        "class A\n",
        "  class << self\n",
        "    def shown = 1\n",
        "    private\n",
        "    def hidden = 2\n",
        "  end\n",
        "end\n",
    );
    let registry = analyze_visibility_registry(source);
    assert_eq!(
        registry.method_visibility("A", "hidden", true),
        Some(Visibility::Private)
    );
    assert_eq!(registry.method_visibility("A", "shown", true), None);
}

#[test]
fn visibility_rendered_output_roundtrips_through_rbs_parser() {
    let source = concat!(
        "class A\n",
        "  def public_method = 1\n",
        "  private def secret = 2\n",
        "  private\n",
        "  def bare_private = 3\n",
        "  protected\n",
        "  def guarded = 4\n",
        "  public\n",
        "  def public_again = 5\n",
        "  private_class_method def self.secret_class = 6\n",
        "  def self.shown_class = 7\n",
        "end\n",
    );
    let registry = analyze_visibility_registry(source);
    let rendered = crate::rbs::render::render_rbs(&registry);
    assert!(
        rendered.contains("private def secret: -> 2"),
        "inline private def missing: {rendered}"
    );
    assert!(
        rendered.contains("private def bare_private: -> 3"),
        "bare private section missing: {rendered}"
    );
    assert!(
        rendered.contains("private def guarded: -> 4"),
        "protected collapses to private: {rendered}"
    );
    assert!(
        rendered.contains("def public_again: -> 5"),
        "public section must drop modifier: {rendered}"
    );
    assert!(
        rendered.contains("private def self.secret_class: -> 6"),
        "private singleton missing: {rendered}"
    );
    assert!(
        rbs_sys::parse_signature(&rendered).is_ok(),
        "rendered RBS must parse: {rendered}"
    );
}

#[test]
fn test_module_function_keeps_singleton_signature_in_sync() {
    let source = concat!(
        "module Helper\n",
        "  module_function\n",
        "\n",
        "  def extract_user_id_from_scopes(scopes)\n",
        "    matches = scopes.grep(/\\Auser:(\\d+)\\z/)\n",
        "    return unless matches.length == 1\n",
        "\n",
        "    Integer(matches[0])\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "lib/helper.rb");
    let instance_sig = registry
        .lookup_method_sig_exact("Helper", "extract_user_id_from_scopes", false)
        .expect("instance module_function sig");
    let singleton_sig = registry
        .lookup_method_sig_exact("Helper", "extract_user_id_from_scopes", true)
        .expect("singleton module_function sig");

    assert_eq!(instance_sig.return_type.to_string(), "Integer?");
    assert_eq!(singleton_sig.return_type.to_string(), "Integer?");
}

#[test]
fn test_integer_literal_handles_i64_min_and_out_of_range_values() {
    let source = concat!(
        "class Limits\n",
        "  def self.min_value\n",
        "    -9223372036854775808\n",
        "  end\n",
        "\n",
        "  def self.too_big\n",
        "    9223372036854775808\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "app/models/limits.rb");
    let min_sig = registry
        .lookup_method_sig_exact("Limits", "min_value", true)
        .expect("min_value sig");
    let too_big_sig = registry
        .lookup_method_sig_exact("Limits", "too_big", true)
        .expect("too_big sig");

    assert_eq!(min_sig.return_type.to_string(), "-9223372036854775808");
    assert_eq!(too_big_sig.return_type.to_string(), "Integer");
}

#[test]
fn test_forwardable_in_singleton_class_stays_singleton() {
    let source = concat!(
        "module Edition\n",
        "  def self.root = \"root\"\n",
        "end\n",
        "\n",
        "module Gitlab\n",
        "  class << self\n",
        "    extend Forwardable\n",
        "    def_delegators :Edition, :root\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "lib/gitlab.rb");
    let sig = registry
        .lookup_method_sig_exact("Gitlab", "root", true)
        .expect("singleton forwardable sig");

    assert_eq!(sig.return_type.to_string(), "\"root\"");
    assert!(
        registry
            .lookup_method_sig_exact("Gitlab", "root", false)
            .is_none(),
        "singleton forwardable helper should not leak into instance methods"
    );
}

#[test]
fn test_forwardable_tracks_static_receiver_method_chain() {
    let source = concat!(
        "class Backend\n",
        "  def status = true\n",
        "end\n",
        "\n",
        "class Service\n",
        "  extend Forwardable\n",
        "\n",
        "  def backend = Backend.new\n",
        "  def_delegator :backend, :status\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "app/service.rb");
    let sig = registry
        .lookup_method_sig_exact("Service", "status", false)
        .expect("forwardable status sig");

    assert_eq!(sig.return_type.to_string(), "true");
}

#[test]
fn test_module_location_recorded() {
    let source = "module Helpers\n  def greet\n    \"hi\"\n  end\nend\n";
    let registry = crate::parser::analyze_source(source);
    let classes = registry.build_classes();
    let helpers = classes
        .iter()
        .find(|c| c.name == "Helpers")
        .expect("Helpers module");
    assert!(helpers.is_module);
    let loc = helpers.loc.expect("module should have location");
    assert_eq!(loc.line, 1);
    assert_eq!(loc.column, 0);
}

#[test]
fn test_nested_class_location() {
    let source = "class Outer\n  class Inner\n    def foo\n    end\n  end\nend\n";
    let registry = crate::parser::analyze_source(source);
    let classes = registry.build_classes();

    let outer = classes
        .iter()
        .find(|c| c.name == "Outer")
        .expect("Outer class");
    let outer_loc = outer.loc.expect("Outer should have location");
    assert_eq!(outer_loc.line, 1);

    let inner = classes
        .iter()
        .find(|c| c.name == "Outer::Inner")
        .expect("Inner class");
    let inner_loc = inner.loc.expect("Inner should have location");
    assert_eq!(inner_loc.line, 2);
    assert_eq!(inner_loc.column, 2);

    let foo = inner
        .methods
        .iter()
        .find(|m| m.name == "foo")
        .expect("foo method");
    let foo_loc = foo.loc.expect("foo should have location");
    assert_eq!(foo_loc.line, 3);
}

#[test]
fn test_attr_reader_location() {
    let source =
        "class A\n  attr_reader :x\n  attr_accessor :y\n  attr_writer :z\n  attr :legacy\nend\n";
    let registry = crate::parser::analyze_source(source);
    let classes = registry.build_classes();
    let a = classes.iter().find(|c| c.name == "A").expect("A class");

    let x_reader = a.methods.iter().find(|m| m.name == "x").expect("x reader");
    let x_loc = x_reader.loc.expect("attr_reader should have location");
    assert_eq!(x_loc.line, 2);
    assert_eq!(x_loc.column, 15);

    let y_reader = a.methods.iter().find(|m| m.name == "y").expect("y reader");
    let y_loc = y_reader
        .loc
        .expect("attr_accessor reader should have location");
    assert_eq!(y_loc.line, 3);
    assert_eq!(y_loc.column, 17);

    let y_writer = a.methods.iter().find(|m| m.name == "y=").expect("y writer");
    let y_w_loc = y_writer
        .loc
        .expect("attr_accessor writer should have location");
    assert_eq!(y_w_loc.line, 3);
    assert_eq!(y_w_loc.column, 17);

    let z_writer = a.methods.iter().find(|m| m.name == "z=").expect("z writer");
    let z_w_loc = z_writer
        .loc
        .expect("attr_writer writer should have location");
    assert_eq!(z_w_loc.line, 4);
    assert_eq!(z_w_loc.column, 15);

    let legacy_reader = a
        .methods
        .iter()
        .find(|m| m.name == "legacy")
        .expect("legacy reader");
    let legacy_loc = legacy_reader.loc.expect("attr reader should have location");
    assert_eq!(legacy_loc.line, 5);
    assert_eq!(legacy_loc.column, 8);
}

#[test]
fn test_attr_renders_with_lazy_rbs_loader() {
    let source = concat!(
        "class Item\n",
        "  attr :name\n",
        "\n",
        "  def initialize\n",
        "    @name = \"item\"\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry =
        crate::parser::analyze_source_with_file_path(source, None, &loader, "scenario.rb");
    let rendered = crate::rbs::render::render_rbs(&registry);

    assert!(rendered.contains("def name: -> \"item\""), "{rendered}");
}

#[test]
fn test_constant_location_recorded() {
    let source = "class A\n  CONST = 1\nend\n";
    let registry = crate::parser::analyze_source(source);
    let classes = registry.build_classes();
    let a = classes.iter().find(|c| c.name == "A").expect("A class");
    let c = a
        .constants
        .iter()
        .find(|constant| constant.name == "CONST")
        .expect("CONST constant");
    let loc = c.loc.expect("constant should have location");
    assert_eq!(loc.line, 2);
    assert_eq!(loc.column, 2);
}

#[test]
fn test_rbs_external_has_no_location() {
    let source = "class A\n  def run\n    B.new.x\n  end\nend\n";
    let rbs_source = "class B\n  def x: -> String\nend\n";
    let mut rbs_reg = crate::registry::TypeRegistry::new();
    crate::rbs::import::load_rbs_string(rbs_source, &mut rbs_reg);
    let registry = crate::parser::analyze_source_with_rbs(source, &rbs_reg);
    let classes = registry.build_classes();

    let b = classes.iter().find(|c| c.name == "B");
    if let Some(b_class) = b {
        for m in &b_class.methods {
            if m.origin.is_rbs_file_source() {
                assert!(m.loc.is_none(), "RBS-loaded method should have no location");
            }
        }
    }

    let a = classes.iter().find(|c| c.name == "A").expect("A class");
    let run = a
        .methods
        .iter()
        .find(|m| m.name == "run")
        .expect("run method");
    assert!(
        run.loc.is_some(),
        "Ruby-defined method should have location"
    );
}

#[test]
fn test_methods_for_file_returns_inferred_types() {
    let source = "class A\n  def add(x, y)\n    x + y\n  end\n  def foo\n    \"x\"\n  end\nend\n";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry = crate::parser::analyze_source_with_file_path(source, None, &loader, "lib/a.rb");
    let methods = registry.methods_for_file("lib/a.rb");

    let foo_method = methods.iter().find(|(_cls, m)| m.name == "foo");
    assert!(foo_method.is_some(), "foo method should be in results");
    let (class_name, sig) = foo_method.unwrap();
    assert_eq!(class_name, "A");
    assert_eq!(sig.return_type.widen().to_string(), "String");
}

#[test]
fn test_methods_for_file_excludes_other_files() {
    let source1 = "class A\n  def x\n  end\nend\n";
    let source2 = "class B\n  def y\n  end\nend\n";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);

    let reg1 = crate::parser::analyze_source_with_file_path(source1, None, &loader, "a.rb");
    let reg2 = crate::parser::analyze_source_with_file_path(source2, Some(&reg1), &loader, "b.rb");

    let methods_a = reg2.methods_for_file("a.rb");
    let methods_b = reg2.methods_for_file("b.rb");

    assert!(
        methods_a.is_empty() || methods_a.iter().all(|(_, m)| m.name != "y"),
        "a.rb should not contain B#y"
    );
    assert_eq!(methods_b.len(), 1);
    assert_eq!(methods_b[0].1.name, "y");
}

#[test]
fn test_methods_for_file_sorted_by_line() {
    let source = concat!(
        "class Z\n",
        "  def zebra\n  end\n",
        "  def alpha\n  end\n",
        "  def middle\n  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry = crate::parser::analyze_source_with_file_path(source, None, &loader, "z.rb");
    let methods = registry.methods_for_file("z.rb");
    assert_eq!(methods.len(), 3);
    assert_eq!(methods[0].1.name, "zebra");
    assert_eq!(methods[1].1.name, "alpha");
    assert_eq!(methods[2].1.name, "middle");
    for w in methods.windows(2) {
        assert!(w[0].1.loc.unwrap().line < w[1].1.loc.unwrap().line);
    }
}

#[test]
fn test_hover_local_variable() {
    let source = concat!(
        "class A\n",
        "  def foo\n",
        "    x = \"x\"\n",
        "    x\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 4, 4);
    assert!(result.is_some(), "hover should find the variable 'x'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "x");
    assert_eq!(hover.ty.to_string(), "\"x\"");
}

#[test]
fn test_hover_integer_variable() {
    let source = concat!(
        "class A\n",
        "  def foo\n",
        "    x = 42\n",
        "    x\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 4, 4);
    assert!(result.is_some());
    let hover = result.unwrap();
    assert_eq!(hover.name, "x");
    assert_eq!(hover.ty.to_string(), "42");
}

#[test]
fn test_hover_exact_tuple_variable() {
    let source = concat!(
        "class A\n",
        "  def foo\n",
        "    xs = [1, 2]\n",
        "    xs\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 4, 4);
    assert!(result.is_some());
    let hover = result.unwrap();
    assert_eq!(hover.name, "xs");
    assert_eq!(hover.ty.to_string(), "[1, 2]");
}

#[test]
fn test_hover_no_match() {
    let source = "class A\n  def foo\n  end\nend\n";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 2, 0);
    assert!(
        result.is_none(),
        "hover should return None for whitespace positions"
    );
}

#[test]
fn test_hover_falls_back_to_token_when_snapshot_is_missing() {
    let source = concat!(
        "class Shared\n",
        "  def with_redis_lock(lock_name)\n",
        "    RedisLock.acquire(key: \"lock:#{lock_name}\")\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 3, 38);
    assert!(
        result.is_some(),
        "hover should return token fallback inside interpolated string"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "lock_name");
    assert_eq!(hover.ty, Type::Untyped);
}

#[test]
fn test_hover_interpolated_string_param_uses_method_scope_type() {
    let source = concat!(
        "class Shared\n",
        "  def with_redis_lock(lock_name = \"name\")\n",
        "    \"lock:#{lock_name}\"\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 3, 13);
    assert!(
        result.is_some(),
        "hover should resolve interpolated method parameter"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "lock_name");
    assert_eq!(hover.ty.to_string(), "String");
}

#[test]
fn test_hover_method_param() {
    let source = concat!(
        "class A\n",
        "  def foo(x)\n",
        "    x\n",
        "  end\n",
        "end\n",
        "A.new.foo(\"x\")\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 3, 4);
    assert!(result.is_some(), "hover should find the param 'x'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "x");
    assert_eq!(hover.ty.to_string(), "String");
}

#[test]
fn test_hover_ivar() {
    let source = concat!(
        "class A\n",
        "  def initialize\n",
        "    @x = \"x\"\n",
        "  end\n",
        "  def foo\n",
        "    @x\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 6, 4);
    assert!(result.is_some(), "hover should find the ivar '@x'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "@x");
    assert_eq!(hover.ty.to_string(), "\"x\"");
}

#[test]
fn test_hover_ivar_or_write() {
    let source = concat!(
        "class A::B\n",
        "end\n",
        "\n",
        "class A\n",
        "  def history\n",
        "    @history ||= A::B.new\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 6, 4);
    assert!(
        result.is_some(),
        "hover should find ivar on ||= left-hand side"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "@history");
    assert_eq!(hover.ty.to_string(), "A::B");
}

#[test]
fn test_hover_new_uses_initialize_signature() {
    let source = concat!(
        "class A::B\n",
        "  def initialize(x, id, y)\n",
        "    nil\n",
        "  end\n",
        "end\n",
        "\n",
        "A::B.new('x', 1, nil)\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 7, 5);
    assert!(result.is_some(), "hover should find constructor call 'new'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "new");
    assert_eq!(hover.ty.to_string(), "A::B");
    assert_eq!(
        hover.display_rbs.as_deref(),
        Some("new: (String x, Integer id, nil y) -> A::B")
    );
}

#[test]
fn test_hover_constant() {
    let source = concat!(
        "MAX = 100\n",
        "class Foo\n",
        "  def bar\n",
        "    MAX\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 4, 4);
    assert!(result.is_some(), "hover should find the constant 'MAX'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "MAX");
    assert_eq!(hover.ty.to_string(), "100");
}

#[test]
fn test_hover_constant_receiver_inside_and_chain() {
    let source = concat!(
        "class Field\n",
        "  ACCEPTED_SCHEMES = %w(https).freeze\n",
        "  def check(parsed_url)\n",
        "    ACCEPTED_SCHEMES.include?(parsed_url.scheme) &&\n",
        "      parsed_url.user.nil?\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 4, 4);
    assert!(
        result.is_some(),
        "hover should find ACCEPTED_SCHEMES in && chain"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "ACCEPTED_SCHEMES");
    assert_eq!(hover.ty.to_string(), "[\"https\"]");
}

#[test]
fn test_hover_method_call_with_receiver_inside_and_chain() {
    let source = concat!(
        "class Field\n",
        "  ACCEPTED_SCHEMES = %w(https).freeze\n",
        "  def check(parsed_url)\n",
        "    ACCEPTED_SCHEMES.include?(parsed_url.scheme) &&\n",
        "      parsed_url.user.nil?\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 4, 21);
    assert!(result.is_some(), "hover should find include? in && chain");
    let hover = result.unwrap();
    assert_eq!(hover.name, "include?");
    assert!(
        hover
            .display_rbs
            .as_deref()
            .is_some_and(|sig| sig.contains("include?"))
    );
}

#[test]
fn test_hover_keyword_param() {
    let source = concat!(
        "class Service\n",
        "  def call(name:)\n",
        "    name\n",
        "  end\n",
        "end\n",
        "Service.new.call(name: \"Bob\")\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 3, 4);
    assert!(
        result.is_some(),
        "hover should find the keyword param 'name'"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "name");
    assert_eq!(hover.ty.to_string(), "String");
}

#[test]
fn test_hover_truthiness_narrows_bool_param_in_if_then_branch() {
    let source = concat!(
        "class A\n",
        "  #: (bool) -> nil\n",
        "  def a(flag)\n",
        "    if flag\n",
        "      flag\n",
        "    else\n",
        "      nil\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 5, 6);
    assert!(
        result.is_some(),
        "hover should find the truthy branch 'flag'"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "flag");
    assert_eq!(hover.ty.to_string(), "true");
}

#[test]
fn test_hover_truthiness_narrows_bool_param_in_if_else_branch() {
    let source = concat!(
        "class A\n",
        "  #: (bool) -> nil\n",
        "  def a(flag)\n",
        "    if flag\n",
        "      nil\n",
        "    else\n",
        "      flag\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 7, 6);
    assert!(
        result.is_some(),
        "hover should find the falsy branch 'flag'"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "flag");
    assert_eq!(hover.ty.to_string(), "false");
}

#[test]
fn test_hover_blank_guard_removes_nil_after_return() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: (Corporation?) -> void\n",
        "  def a(corporation)\n",
        "    return if corporation.blank?\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 7, 4);
    assert!(
        result.is_some(),
        "hover should find 'corporation' after the blank? guard"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_blank_then_branch_narrows_to_nil() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: (Corporation?) -> void\n",
        "  def a(corporation)\n",
        "    if corporation.blank?\n",
        "      corporation\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 7, 6);
    assert!(
        result.is_some(),
        "hover should find 'corporation' in the blank? then branch"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "nil");
}

#[test]
fn test_hover_unless_blank_body_removes_nil() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: (Corporation?) -> void\n",
        "  def a(corporation)\n",
        "    unless corporation.blank?\n",
        "      corporation\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 7, 6);
    assert!(
        result.is_some(),
        "hover should find 'corporation' in the unless-blank? body"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_ivar_blank_guard_removes_nil_after_return() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @corporation = flag ? Corporation.new : nil\n",
        "  end\n",
        "  def process\n",
        "    return if @corporation.blank?\n",
        "    @corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 9, 4);
    assert!(
        result.is_some(),
        "hover should find '@corporation' after the blank? guard"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "@corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_ivar_nil_guard_then_branch() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @corporation = flag ? Corporation.new : nil\n",
        "  end\n",
        "  def process\n",
        "    if @corporation.nil?\n",
        "      @corporation\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 9, 6);
    assert!(
        result.is_some(),
        "hover should find '@corporation' in the nil? then branch"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "@corporation");
    assert_eq!(hover.ty.to_string(), "nil");
}

#[test]
fn test_hover_ivar_fact_invalidated_by_self_call() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @corporation = flag ? Corporation.new : nil\n",
        "  end\n",
        "  def helper\n",
        "    @corporation = nil\n",
        "  end\n",
        "  def process\n",
        "    return if @corporation.blank?\n",
        "    helper\n",
        "    @corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 13, 4);
    assert!(result.is_some(), "hover should find '@corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "@corporation");
    assert_eq!(hover.ty.to_string(), "Corporation?");
}

#[test]
fn test_hover_ivar_fact_invalidated_by_ivar_write() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @corporation = flag ? Corporation.new : nil\n",
        "  end\n",
        "  def process\n",
        "    return if @corporation.blank?\n",
        "    @corporation = nil\n",
        "    @corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 10, 4);
    assert!(result.is_some(), "hover should find '@corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "@corporation");
    assert_eq!(hover.ty.to_string(), "nil");
}

#[test]
fn test_hover_ivar_fact_not_leaked_into_block_that_writes_it() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @corporation = flag ? Corporation.new : nil\n",
        "  end\n",
        "  #: (Array[Integer]) -> void\n",
        "  def process(items)\n",
        "    return if @corporation.blank?\n",
        "    items.each { @corporation; @corporation = nil }\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 10, 17);
    assert!(
        result.is_some(),
        "hover should find '@corporation' in block"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "@corporation");
    assert_eq!(hover.ty.to_string(), "Corporation?");
}

#[test]
fn test_hover_ivar_fact_survives_other_receiver_call() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class Other\n",
        "  def foo\n",
        "    nil\n",
        "  end\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @corporation = flag ? Corporation.new : nil\n",
        "  end\n",
        "  #: (Other) -> void\n",
        "  def process(other)\n",
        "    return if @corporation.blank?\n",
        "    other.foo\n",
        "    @corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 16, 4);
    assert!(result.is_some(), "hover should find '@corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "@corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_ivar_fact_invalidated_by_call_in_assignment_rhs() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @corporation = flag ? Corporation.new : nil\n",
        "  end\n",
        "  def helper\n",
        "    @corporation = nil\n",
        "  end\n",
        "  def process\n",
        "    return if @corporation.blank?\n",
        "    result = helper\n",
        "    [result, @corporation]\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 13, 13);
    assert!(result.is_some(), "hover should find '@corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "@corporation");
    assert_eq!(hover.ty.to_string(), "Corporation?");
}

#[test]
fn test_hover_ivar_fact_survives_assignment_without_self_call() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @corporation = flag ? Corporation.new : nil\n",
        "  end\n",
        "  def process\n",
        "    return if @corporation.blank?\n",
        "    result = 1 + 2\n",
        "    [result, @corporation]\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 10, 13);
    assert!(result.is_some(), "hover should find '@corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "@corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_self_method_blank_guard_removes_nil_after_return() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: -> Corporation?\n",
        "  def corporation\n",
        "    @corporation\n",
        "  end\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 10, 4);
    assert!(
        result.is_some(),
        "hover should find 'corporation' after the blank? guard"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_self_method_fact_survives_own_reread() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: -> Corporation?\n",
        "  def corporation\n",
        "    @corporation\n",
        "  end\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    corporation\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 11, 4);
    assert!(result.is_some(), "hover should find 'corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_self_method_fact_invalidated_by_other_self_call() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: -> Corporation?\n",
        "  def corporation\n",
        "    @corporation\n",
        "  end\n",
        "  def helper\n",
        "    @corporation = nil\n",
        "  end\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    helper\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 14, 4);
    assert!(result.is_some(), "hover should find 'corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation?");
}

#[test]
fn test_hover_self_method_fact_not_leaked_into_block_that_writes_it() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: -> Corporation?\n",
        "  def corporation\n",
        "    @corporation\n",
        "  end\n",
        "  #: (Array[Integer]) -> void\n",
        "  def process(items)\n",
        "    return if corporation.blank?\n",
        "    items.each { corporation; @corporation = nil }\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 11, 18);
    assert!(result.is_some(), "hover should find 'corporation' in block");
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation?");
}

#[test]
fn test_hover_self_method_fact_survives_other_receiver_call() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class Other\n",
        "  def foo\n",
        "    nil\n",
        "  end\n",
        "end\n",
        "class A\n",
        "  #: -> Corporation?\n",
        "  def corporation\n",
        "    @corporation\n",
        "  end\n",
        "  #: (Other) -> void\n",
        "  def process(other)\n",
        "    return if corporation.blank?\n",
        "    other.foo\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 17, 4);
    assert!(result.is_some(), "hover should find 'corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_self_method_local_shadows_method() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: -> Corporation?\n",
        "  def corporation\n",
        "    @corporation\n",
        "  end\n",
        "  #: (Corporation?) -> void\n",
        "  def process(c)\n",
        "    corporation = c\n",
        "    return if corporation.blank?\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 12, 4);
    assert!(result.is_some(), "hover should find local 'corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    // If a local with the same name exists, local narrowing takes priority.
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_memoized_reader_guard() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: -> Corporation?\n",
        "  def corporation\n",
        "    @corporation ||= Corporation.new\n",
        "  end\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 10, 4);
    assert!(result.is_some(), "hover should find 'corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_self_method_fact_invalidated_by_backing_ivar_write() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: -> Corporation?\n",
        "  def corporation\n",
        "    @corporation\n",
        "  end\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    @corporation = nil\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 11, 4);
    assert!(result.is_some(), "hover should find 'corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    // Writing to the backing ivar discards the reader's fact and reverts to the declared type. Since the link between the reader and the ivar is statically unknown, we err conservative (discard all method-name facts).
    assert_eq!(hover.ty.to_string(), "Corporation?");
}

#[test]
fn test_hover_self_method_fact_survives_unrelated_ivar_key() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @y = flag ? Corporation.new : nil\n",
        "  end\n",
        "  #: -> Corporation?\n",
        "  def corporation\n",
        "    @corporation\n",
        "  end\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    return if @y.blank?\n",
        "    @other = 1\n",
        "    @y\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let y = crate::parser::hover_at(source, None, &loader, "test.rb", 15, 4);
    assert!(y.is_some(), "hover should find '@y'");
    assert_eq!(y.unwrap().ty.to_string(), "Corporation");
    // On the other hand, the method-name fact is conservatively discarded and reverts to the declared type.
    let corporation = crate::parser::hover_at(source, None, &loader, "test.rb", 16, 4);
    assert!(corporation.is_some(), "hover should find 'corporation'");
    assert_eq!(corporation.unwrap().ty.to_string(), "Corporation?");
}

#[test]
fn test_hover_unannotated_reader_guard_removes_nil() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  def initialize(flag)\n",
        "    @corporation = flag ? Corporation.new : nil\n",
        "  end\n",
        "  def corporation\n",
        "    @corporation\n",
        "  end\n",
        "  def process\n",
        "    corporation\n",
        "    return if corporation.blank?\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let pre = crate::parser::hover_at(source, None, &loader, "test.rb", 11, 4);
    assert_eq!(
        pre.map(|h| h.ty.to_string()),
        Some("Corporation?".to_string())
    );
    // After the guard, nil is excluded (narrowing works even for an unannotated reader).
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 13, 4);
    assert!(result.is_some(), "hover should find 'corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_chained_pure_reader_guards_keep_facts() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class Owner\n",
        "end\n",
        "class A\n",
        "  #: Corporation?\n",
        "  attr_reader :corporation\n",
        "  #: Owner?\n",
        "  attr_reader :owner\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    return if owner.blank?\n",
        "    corporation\n",
        "    owner\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let corporation = crate::parser::hover_at(source, None, &loader, "test.rb", 13, 4);
    assert!(corporation.is_some(), "hover should find 'corporation'");
    assert_eq!(corporation.unwrap().ty.to_string(), "Corporation");
    let owner = crate::parser::hover_at(source, None, &loader, "test.rb", 14, 4);
    assert!(owner.is_some(), "hover should find 'owner'");
    assert_eq!(owner.unwrap().ty.to_string(), "Owner");
}

#[test]
fn test_hover_chained_bare_ivar_reader_endless_keeps_facts() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class Owner\n",
        "end\n",
        "class A\n",
        "  #: Corporation?\n",
        "  attr_reader :corporation\n",
        "  #: -> Owner?\n",
        "  def owner = @owner\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    return if owner.blank?\n",
        "    corporation\n",
        "    owner\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let corporation = crate::parser::hover_at(source, None, &loader, "test.rb", 13, 4);
    assert!(corporation.is_some(), "hover should find 'corporation'");
    assert_eq!(corporation.unwrap().ty.to_string(), "Corporation");
    let owner = crate::parser::hover_at(source, None, &loader, "test.rb", 14, 4);
    assert!(owner.is_some(), "hover should find 'owner'");
    assert_eq!(owner.unwrap().ty.to_string(), "Owner");
}

#[test]
fn test_hover_chained_bare_ivar_reader_block_form_keeps_facts() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class Owner\n",
        "end\n",
        "class A\n",
        "  #: Corporation?\n",
        "  attr_reader :corporation\n",
        "  #: -> Owner?\n",
        "  def owner\n",
        "    @owner\n",
        "  end\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    return if owner.blank?\n",
        "    corporation\n",
        "    owner\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let corporation = crate::parser::hover_at(source, None, &loader, "test.rb", 15, 4);
    assert!(corporation.is_some(), "hover should find 'corporation'");
    assert_eq!(corporation.unwrap().ty.to_string(), "Corporation");
    let owner = crate::parser::hover_at(source, None, &loader, "test.rb", 16, 4);
    assert!(owner.is_some(), "hover should find 'owner'");
    assert_eq!(owner.unwrap().ty.to_string(), "Owner");
}

#[test]
fn test_hover_chained_multi_statement_reader_still_invalidates() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class Owner\n",
        "end\n",
        "class A\n",
        "  #: Corporation?\n",
        "  attr_reader :corporation\n",
        "  #: -> Owner?\n",
        "  def owner\n",
        "    log\n",
        "    @owner\n",
        "  end\n",
        "  def log = @logged = true\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    return if owner.blank?\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let corporation = crate::parser::hover_at(source, None, &loader, "test.rb", 17, 4);
    assert!(corporation.is_some(), "hover should find 'corporation'");
    assert_eq!(corporation.unwrap().ty.to_string(), "Corporation?");
}

#[test]
fn test_hover_chained_guard_with_non_reader_still_invalidates() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: Corporation?\n",
        "  attr_reader :corporation\n",
        "  #: -> Integer\n",
        "  def score\n",
        "    @score = 41 + 1\n",
        "  end\n",
        "  def process\n",
        "    return if corporation.blank?\n",
        "    return if score.zero?\n",
        "    corporation\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 13, 4);
    assert!(result.is_some(), "hover should find 'corporation'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation?");
}

#[test]
fn test_class_type_base_name_normalizes_absolute_path() {
    assert_eq!(
        InferenceEngine::class_type_base_name("::Foo::Bar"),
        "Foo::Bar"
    );
    assert_eq!(
        InferenceEngine::class_type_base_name("Foo::Bar[Integer]"),
        "Foo::Bar"
    );
    assert_eq!(
        InferenceEngine::class_type_base_name("::Foo::Bar[Integer]"),
        "Foo::Bar"
    );
}

#[test]
fn test_hover_instance_of_module_does_not_narrow() {
    // instance_of? on a namespace module can't be narrowed to a class, so we don't narrow it (collapsing to the Class type of the module's name would leave every method unresolved).
    let source = concat!(
        "module Wrapper\n",
        "end\n",
        "class A\n",
        "  #: (String | Integer) -> void\n",
        "  def a(x)\n",
        "    if x.instance_of?(Wrapper)\n",
        "      x\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 7, 6);
    assert!(result.is_some(), "hover should find 'x'");
    let hover = result.unwrap();
    assert_eq!(hover.name, "x");
    assert_eq!(hover.ty.to_string(), "Integer | String");
}

#[test]
fn test_hover_blank_then_branch_keeps_blankable_string() {
    let source = concat!(
        "class A\n",
        "  #: (String?) -> void\n",
        "  def a(x)\n",
        "    if x.blank?\n",
        "      x\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 5, 6);
    assert!(
        result.is_some(),
        "hover should find 'x' in the blank? then branch"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "x");
    assert_eq!(hover.ty.to_string(), "String?");
}

#[test]
fn test_hover_not_blank_then_branch_removes_nil() {
    let source = concat!(
        "class Corporation\n",
        "end\n",
        "class A\n",
        "  #: (Corporation?) -> void\n",
        "  def a(corporation)\n",
        "    if !corporation.blank?\n",
        "      corporation\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 7, 6);
    assert!(
        result.is_some(),
        "hover should find 'corporation' in the !blank? then branch"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "corporation");
    assert_eq!(hover.ty.to_string(), "Corporation");
}

#[test]
fn test_hover_predicate_literal_return_narrows_union_then_else() {
    let source = concat!(
        "class Admin\n",
        "  #: -> true\n",
        "  def admin? = true\n",
        "end\n",
        "class Guest\n",
        "  #: -> false\n",
        "  def admin? = false\n",
        "end\n",
        "class A\n",
        "  #: (Admin | Guest) -> void\n",
        "  def a(x)\n",
        "    if x.admin?\n",
        "      x\n",
        "    else\n",
        "      x\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let then_hover = crate::parser::hover_at(source, None, &loader, "test.rb", 13, 6).unwrap();
    assert_eq!(then_hover.name, "x");
    assert_eq!(then_hover.ty.to_string(), "Admin");
    let else_hover = crate::parser::hover_at(source, None, &loader, "test.rb", 15, 6).unwrap();
    assert_eq!(else_hover.name, "x");
    assert_eq!(else_hover.ty.to_string(), "Guest");
}

#[test]
fn test_hover_predicate_inferred_literal_return_narrows_union() {
    let source = concat!(
        "class Admin\n",
        "  def admin? = true\n",
        "end\n",
        "class Guest\n",
        "  def admin? = false\n",
        "end\n",
        "class A\n",
        "  #: (Admin | Guest) -> void\n",
        "  def a(x)\n",
        "    if x.admin?\n",
        "      x\n",
        "    else\n",
        "      x\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let then_hover = crate::parser::hover_at(source, None, &loader, "test.rb", 11, 6).unwrap();
    assert_eq!(then_hover.name, "x");
    assert_eq!(then_hover.ty.to_string(), "Admin");
    let else_hover = crate::parser::hover_at(source, None, &loader, "test.rb", 13, 6).unwrap();
    assert_eq!(else_hover.name, "x");
    assert_eq!(else_hover.ty.to_string(), "Guest");
}

#[test]
fn test_hover_predicate_unknown_member_stays_both_sides() {
    let source = concat!(
        "class Admin\n",
        "  #: -> true\n",
        "  def admin? = true\n",
        "end\n",
        "class Guest\n",
        "end\n",
        "class A\n",
        "  #: (Admin | Guest) -> void\n",
        "  def a(x)\n",
        "    if x.admin?\n",
        "      x\n",
        "    else\n",
        "      x\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let then_hover = crate::parser::hover_at(source, None, &loader, "test.rb", 11, 6).unwrap();
    assert_eq!(then_hover.name, "x");
    assert_eq!(then_hover.ty.to_string(), "Admin | Guest");
    let else_hover = crate::parser::hover_at(source, None, &loader, "test.rb", 13, 6).unwrap();
    assert_eq!(else_hover.name, "x");
    assert_eq!(else_hover.ty.to_string(), "Guest");
}

#[test]
fn test_hover_predicate_unresolved_return_does_not_narrow() {
    let source = concat!(
        "class Admin\n",
        "  def admin? = missing_helper\n",
        "end\n",
        "class Guest\n",
        "end\n",
        "class A\n",
        "  #: (Admin | Guest) -> void\n",
        "  def a(x)\n",
        "    if x.admin?\n",
        "      x\n",
        "    else\n",
        "      x\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let then_hover = crate::parser::hover_at(source, None, &loader, "test.rb", 10, 6).unwrap();
    assert_eq!(then_hover.name, "x");
    assert_eq!(then_hover.ty.to_string(), "Admin | Guest");
    let else_hover = crate::parser::hover_at(source, None, &loader, "test.rb", 12, 6).unwrap();
    assert_eq!(else_hover.name, "x");
    assert_eq!(else_hover.ty.to_string(), "Admin | Guest");
}

#[test]
fn test_hover_present_else_branch_keeps_blankable_string() {
    let source = concat!(
        "class A\n",
        "  #: (String?) -> void\n",
        "  def a(x)\n",
        "    if x.present?\n",
        "      x\n",
        "    else\n",
        "      x\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let else_hover = crate::parser::hover_at(source, None, &loader, "test.rb", 7, 6).unwrap();
    assert_eq!(else_hover.name, "x");
    assert_eq!(else_hover.ty.to_string(), "String?");
}

#[test]
fn test_code_lens_format() {
    let source = concat!(
        "class A\n",
        "  def add(a, b)\n",
        "    a + b\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let registry = crate::parser::analyze_source_with_file_path(source, None, &loader, "calc.rb");
    let methods = registry.methods_for_file("calc.rb");
    assert_eq!(methods.len(), 1);
    let (class_name, sig) = &methods[0];
    assert_eq!(class_name, "A");
    assert_eq!(sig.name, "add");
    assert!(sig.loc.is_some());
    let lens_text = crate::rbs::display::format_method_sig_for_lens(sig);
    assert!(
        lens_text.contains("->"),
        "CodeLens text should contain '->'"
    );
}

#[test]
fn test_file_deps_class_definition() {
    let source = "class User\n  def name; end\nend\n";
    let (_registry, deps) =
        crate::parser::analyze_source_with_deps(source, None, None, Some("user.rb"));
    assert!(deps.defined_symbols.contains("User"), "should define User");
}

#[test]
fn test_file_deps_module_definition() {
    let source = "module Auth\nend\n";
    let (_registry, deps) =
        crate::parser::analyze_source_with_deps(source, None, None, Some("auth.rb"));
    assert!(deps.defined_symbols.contains("Auth"), "should define Auth");
}

#[test]
fn test_file_deps_superclass_reference() {
    let source = "class Admin < User\nend\n";
    let (_registry, deps) =
        crate::parser::analyze_source_with_deps(source, None, None, Some("admin.rb"));
    assert!(
        deps.defined_symbols.contains("Admin"),
        "should define Admin"
    );
    assert!(
        deps.referenced_symbols.contains("User"),
        "should reference User via superclass"
    );
}

#[test]
fn test_file_deps_mixin_reference() {
    let source = concat!(
        "class Controller\n",
        "  include Auth\n",
        "  extend Logger\n",
        "  prepend Cache\n",
        "end\n",
    );
    let (_registry, deps) =
        crate::parser::analyze_source_with_deps(source, None, None, Some("ctrl.rb"));
    assert!(deps.referenced_symbols.contains("Auth"));
    assert!(deps.referenced_symbols.contains("Logger"));
    assert!(deps.referenced_symbols.contains("Cache"));
}

#[test]
fn test_hover_method_call_with_receiver() {
    let source = concat!(
        "class A\n",
        "  def hello\n",
        "    'hello world'\n",
        "  end\n",
        "end\n",
        "A.new.hello\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 6, 6);
    assert!(
        result.is_some(),
        "hover should find the method call 'hello'"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "hello");
    assert_eq!(hover.ty.to_string(), "\"hello world\"");
}

#[test]
fn test_hover_method_call_no_receiver() {
    let source = concat!(
        "class A\n",
        "  def double(x)\n",
        "    x * 2\n",
        "  end\n",
        "  def run\n",
        "    double(3)\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 6, 4);
    assert!(
        result.is_some(),
        "hover should find the method call 'double' without receiver"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "double");
}

#[test]
fn test_hover_method_definition_name_shows_callable_type() {
    let source = concat!("class A\n", "  def foo\n", "    nil\n", "  end\n", "end\n",);
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 2, 6);
    assert!(
        result.is_some(),
        "hover should find the method definition name 'foo'"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "foo");
    assert_eq!(hover.ty.to_string(), "nil");
    assert_eq!(hover.display_rbs.as_deref(), Some("-> nil"));
}

#[test]
fn test_hover_method_parameter_in_definition_header() {
    let source = concat!(
        "class A\n",
        "  def foo=(x)\n",
        "    x\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 2, 11);
    assert!(
        result.is_some(),
        "hover should find the method parameter 'x' in the definition header"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "x");
    assert_eq!(hover.ty.to_string(), "untyped");
    assert!(hover.display_rbs.is_none());
}

#[test]
fn test_hover_self_shows_current_class_type() {
    let source = concat!(
        "class A\n",
        "  def foo\n",
        "    helper(self)\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 3, 11);
    assert!(result.is_some(), "hover should find self");
    let hover = result.unwrap();
    assert_eq!(hover.name, "self");
    assert_eq!(hover.ty.to_string(), "A");
    assert!(hover.display_rbs.is_none());
}

#[test]
fn test_hover_setter_lhs_shows_assigned_value_type() {
    let source = concat!(
        "class A; end\n",
        "class B\n",
        "  #: (A x) -> A\n",
        "  def x=(x)\n",
        "    x\n",
        "  end\n",
        "  def foo(x)\n",
        "    self.x = x\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 8, 9);
    assert!(result.is_some(), "hover should find setter lhs");
    let hover = result.unwrap();
    assert_eq!(hover.name, "x");
    assert_eq!(hover.ty.to_string(), "A");
    assert!(hover.display_rbs.is_none());
}

#[test]
fn test_hover_each_on_bare_method_call_receiver() {
    let source = concat!(
        "class Sample\n",
        "  #: -> Array[Integer]\n",
        "  def foo\n",
        "    [1, 2]\n",
        "  end\n",
        "  def bar\n",
        "    foo.each do |x|\n",
        "      x\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let result = crate::parser::hover_at(source, None, &loader, "test.rb", 7, 8);
    assert!(
        result.is_some(),
        "hover should find 'each' on the bare method call receiver"
    );
    let hover = result.unwrap();
    assert_eq!(hover.name, "each");
    assert_eq!(hover.ty.to_string(), "Array[Integer]");
    assert_eq!(
        hover.display_rbs.as_deref(),
        Some("each: () { (Integer element) -> void } -> Array[Integer]")
    );
}

#[test]
fn test_hover_performance() {
    for method_count in [200, 1000] {
        let mut source = String::from("class BigApp\n");
        for i in 0..method_count {
            source.push_str(&format!("  def method_{i}(x)\n    x.to_s\n  end\n"));
        }
        let call_line = method_count * 3 + 3;
        source.push_str(&format!("end\nBigApp.new.method_{}\n", method_count / 2));
        let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
        let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
        let expected = crate::parser::hover_at(&source, None, &loader, "test.rb", call_line, 12);
        assert!(
            expected.is_some(),
            "hover should resolve the generated method call"
        );

        let start = std::time::Instant::now();
        let iterations = 20;
        for _ in 0..iterations {
            let _ = crate::parser::hover_at(&source, None, &loader, "test.rb", call_line, 12);
        }
        let elapsed = start.elapsed();
        let per_call_us = elapsed.as_micros() / iterations as u128;
        let lines = source.lines().count();
        eprintln!(
            "hover_at: {iterations} calls in {:.1}ms, {per_call_us}µs/call ({lines} lines, {method_count} methods)",
            elapsed.as_secs_f64() * 1000.0,
        );
        let running_on_github_actions = std::env::var_os("GITHUB_ACTIONS").is_some();
        let max_per_call_us = if method_count >= 1000 {
            if running_on_github_actions {
                // GitHub Actions runners have high variance;
                300_000
            } else {
                // This debug-build guard runs inside the full test suite, so keep it loose enough to avoid machine-load flakes while still catching major regressions.
                200_000
            }
        } else {
            100_000
        };
        if std::env::var_os("TYDA_STRICT_PERF_TESTS").is_some() {
            assert!(
                per_call_us < max_per_call_us,
                "hover_at should be under {max_per_call_us}µs per call, got {per_call_us}µs"
            );
        } else if per_call_us >= max_per_call_us {
            eprintln!(
                "hover_at exceeded report-only threshold: expected < {max_per_call_us}µs per call, got {per_call_us}µs"
            );
        }
    }
}

#[test]
fn test_file_deps_self_defined_not_in_references() {
    let source = "class Foo\nend\nclass Bar < Foo\nend\n";
    let (_registry, deps) =
        crate::parser::analyze_source_with_deps(source, None, None, Some("f.rb"));
    assert!(deps.defined_symbols.contains("Foo"));
    assert!(deps.defined_symbols.contains("Bar"));
    assert!(
        !deps.referenced_symbols.contains("Foo"),
        "Foo is defined in the same file, should not be in references"
    );
}

#[test]
fn extracts_sorbet_class_type_params_from_preceding_comment() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("sorbet")).expect("mkdir sorbet");
    std::fs::write(dir.path().join("sorbet/config"), ".\n").expect("write sorbet/config");
    let source = "\
# @requires_ancestor: ::Kernel
#: [out Elem]
class Box
  #: -> Elem
  def first
  end
end
";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let file_path = dir.path().join("box.rb");
    std::fs::write(&file_path, source).expect("write box.rb");
    let registry = crate::parser::analyze_source_with_file_path(
        source,
        None,
        &loader,
        file_path.to_str().expect("utf8 path"),
    );
    assert_eq!(registry.get_class_type_params("Box"), ["Elem"]);
}

#[test]
fn extracts_sorbet_singleton_class_type_params_from_preceding_comment() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("sorbet")).expect("mkdir sorbet");
    std::fs::write(dir.path().join("sorbet/config"), ".\n").expect("write sorbet/config");
    let source = "\
module Factory
  #: [InstanceType]
  class << self
    #: -> InstanceType
    def make = nil
  end
end
";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let file_path = dir.path().join("factory.rb");
    std::fs::write(&file_path, source).expect("write factory.rb");
    let registry = crate::parser::analyze_source_with_file_path(
        source,
        None,
        &loader,
        file_path.to_str().expect("utf8 path"),
    );
    assert_eq!(registry.get_class_type_params("Factory"), ["InstanceType"]);
}

#[test]
fn supports_sorbet_self_as_comment_inside_block() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("sorbet")).expect("mkdir sorbet");
    std::fs::write(dir.path().join("sorbet/config"), ".\n").expect("write sorbet/config");
    let source = "\
class Config
  #: -> Integer
  def timeout = 1
end

class Use
  def value
    1.times do
      #: self as Config
      return timeout
    end
  end
end
";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let file_path = dir.path().join("use.rb");
    std::fs::write(&file_path, source).expect("write use.rb");
    let registry = crate::parser::analyze_source_with_file_path(
        source,
        None,
        &loader,
        file_path.to_str().expect("utf8 path"),
    );
    assert_eq!(
        registry.lookup_method_return_type("Use", "value"),
        Some(Type::Integer)
    );
}

#[test]
fn supports_block_self_type_from_sorbet_rbs_comment() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("sorbet")).expect("mkdir sorbet");
    std::fs::write(dir.path().join("sorbet/config"), ".\n").expect("write sorbet/config");
    let source = "\
class Config
  #: -> Integer
  def timeout = 1
end

class Builder
  #: { () [self: Config] -> void } -> void
  def self.configure
  end
end

class Use
  def value
    x = 1
    Builder.configure do
      x = timeout
    end
    x
  end
end
";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let file_path = dir.path().join("builder.rb");
    std::fs::write(&file_path, source).expect("write builder.rb");
    let registry = crate::parser::analyze_source_with_file_path(
        source,
        None,
        &loader,
        file_path.to_str().expect("utf8 path"),
    );
    assert_eq!(
        registry.lookup_method_return_type("Use", "value"),
        Some(Type::Integer)
    );
}

#[test]
fn supports_requires_ancestor_comment_for_module_lookup() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("sorbet")).expect("mkdir sorbet");
    std::fs::write(dir.path().join("sorbet/config"), ".\n").expect("write sorbet/config");
    let source = "\
class Core
  #: -> String
  def helper = \"\"
end

# @requires_ancestor: ::Core
module NeedsCore
  def value
    helper
  end
end
";
    let core_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs/core");
    let loader = crate::rbs::stdlib_loader::LazyRbsLoader::new(core_dir);
    let file_path = dir.path().join("needs_core.rb");
    std::fs::write(&file_path, source).expect("write needs_core.rb");
    let registry = crate::parser::analyze_source_with_file_path(
        source,
        None,
        &loader,
        file_path.to_str().expect("utf8 path"),
    );
    assert_eq!(registry.get_required_ancestors("NeedsCore").len(), 1);
    assert_eq!(
        registry.lookup_method_return_type("NeedsCore", "value"),
        Some(Type::String)
    );
}
