use std::path::PathBuf;

use tyda::analysis::{
    AnalysisOptions, analyze_cli_diagnostic_target_snapshot_timed, analyze_source_for_display,
    cli_diagnostics_from_snapshot,
};
use tyda::project::{DslActivation, ProjectVersions};
use tyda::rbs::stdlib_loader::LazyRbsLoader;
use tyda::registry::TypeRegistry;

fn diagnostics(source: &str, compact: bool) -> Vec<tyda::diagnostics::TypeDiagnostic> {
    diagnostics_with_registry(source, None, compact)
}

fn diagnostics_with_registry(
    source: &str,
    workspace_registry: Option<&TypeRegistry>,
    compact: bool,
) -> Vec<tyda::diagnostics::TypeDiagnostic> {
    diagnostics_in_project(source, workspace_registry, None, compact)
}

fn diagnostics_in_project(
    source: &str,
    workspace_registry: Option<&TypeRegistry>,
    project_root: Option<PathBuf>,
    compact: bool,
) -> Vec<tyda::diagnostics::TypeDiagnostic> {
    let vendor_rbs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs");
    let lazy_loader =
        LazyRbsLoader::from_rbs_roots(vec![vendor_rbs.join("core"), vendor_rbs.join("stdlib")]);
    let file_path = "optional_nil_guard.rb";
    let options = AnalysisOptions {
        rails_mode: false,
        dsl_activation: DslActivation::default(),
        project_versions: ProjectVersions::default(),
        project_root,
    };
    let snapshot = if compact {
        analyze_cli_diagnostic_target_snapshot_timed(
            source,
            workspace_registry,
            &lazy_loader,
            None,
            file_path,
            options,
            true,
        )
        .0
    } else {
        analyze_source_for_display(
            source,
            workspace_registry,
            Some(&lazy_loader),
            None,
            Some(file_path),
            options,
        )
        .0
    };
    cli_diagnostics_from_snapshot(
        &snapshot,
        source,
        file_path,
        &lazy_loader,
        None,
        workspace_registry,
    )
}

#[test]
fn nil_guard_on_optional_parameters_removes_nil_but_preserves_false() {
    let direct = diagnostics("false.chomp\n", false);
    let direct_missing: Vec<_> = direct
        .iter()
        .filter(|diagnostic| diagnostic.code == "missing_method")
        .map(|diagnostic| diagnostic.unresolved_method.as_str())
        .collect();
    assert_eq!(direct_missing, ["FalseClass#chomp"], "{direct:?}");
    let source = concat!(
        "class OptionalNilGuard\n",
        "  def access(path = nil)\n",
        "    return if path.nil?\n",
        "    path.chomp\n",
        "  end\n",
        "  def equality(path = nil)\n",
        "    return if path == nil\n",
        "    path.chomp\n",
        "  end\n",
        "  def keyword(path: nil)\n",
        "    return if path.nil?\n",
        "    path.chomp\n",
        "  end\n",
        "end\n",
        "OptionalNilGuard.new.access(\"path\")\n",
        "OptionalNilGuard.new.equality(\"path\")\n",
        "OptionalNilGuard.new.keyword(path: \"path\")\n",
    );
    let false_source = concat!(
        "class OptionalFalseGuard\n",
        "  #: (String | false | nil) -> untyped\n",
        "  def access(path)\n",
        "    return if path.nil?\n",
        "    path.chomp\n",
        "  end\n",
        "end\n",
    );

    for compact in [false, true] {
        let actual = diagnostics(source, compact);
        let missing_methods: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| diagnostic.unresolved_method.as_str())
            .collect();
        assert!(
            !missing_methods.contains(&"NilClass#chomp"),
            "compact={compact}: {missing_methods:?}"
        );

        let actual = diagnostics(false_source, compact);
        let missing_methods: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| diagnostic.unresolved_method.as_str())
            .collect();
        assert!(
            missing_methods.contains(&"FalseClass#chomp"),
            "compact={compact}: {missing_methods:?}"
        );
        assert!(
            !missing_methods.contains(&"NilClass#chomp"),
            "compact={compact}: {missing_methods:?}"
        );
    }
}

#[test]
fn singleton_method_returns_resolve_with_singleton_ivar_context() {
    let source = concat!(
        "class SingletonIvarDiagnostics\n",
        "  @value = \"singleton\"\n",
        "  def initialize\n",
        "    @value = nil\n",
        "  end\n",
        "  def value = @value\n",
        "  def self.value = @value\n",
        "  def self.call\n",
        "    value.missing_method\n",
        "  end\n",
        "  def self.call_instance_method\n",
        "    new.value.missing_method\n",
        "  end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let missing_methods: Vec<_> = actual
        .iter()
        .filter(|diagnostic| diagnostic.code == "missing_method")
        .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
        .collect();

    assert!(
        missing_methods.contains(&(9, "String#missing_method")),
        "the singleton method returns String: {missing_methods:?}"
    );
    assert!(
        !missing_methods.contains(&(9, "NilClass#missing_method")),
        "the instance-side nil ivar must not leak into singleton diagnostics: {missing_methods:?}"
    );
    assert!(
        missing_methods.contains(&(12, "NilClass#missing_method")),
        "an explicit instance receiver must keep instance ivar types in singleton scope: {missing_methods:?}"
    );
    assert!(
        !missing_methods.contains(&(12, "String#missing_method")),
        "singleton ivars must not leak into explicit instance calls: {missing_methods:?}"
    );
}

#[test]
fn singleton_method_discoverability_uses_singleton_dispatch() {
    let source = concat!(
        "class SingletonMethodMissing\n",
        "  def value = \"instance\"\n",
        "  def self.call\n",
        "    value\n",
        "  end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let missing_methods: Vec<_> = actual
        .iter()
        .filter(|diagnostic| diagnostic.code == "missing_method")
        .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
        .collect();

    assert!(
        missing_methods.contains(&(4, "SingletonMethodMissing#value")),
        "an instance method must not make a missing singleton call discoverable: {missing_methods:?}"
    );
}

#[test]
fn singleton_param_refs_use_enclosing_dispatch_for_same_named_methods() {
    let source = concat!(
        "class LoadParamConfig\n",
        "end\n",
        "class LoadParamCollision\n",
        "  def load(path)\n",
        "    LoadParamCollision.consume(path)\n",
        "    path\n",
        "  end\n",
        "  def self.load(conf)\n",
        "    [1].each do\n",
        "      conf.singleton_only_missing\n",
        "    end\n",
        "    LoadParamCollision.consume(conf)\n",
        "    conf\n",
        "  end\n",
        "end\n",
        "class OppositeInstanceSignature\n",
        "  def self.load(value)\n",
        "    value.singleton_only_missing\n",
        "  end\n",
        "end\n",
        "class OppositeSingletonSignature\n",
        "  def load(value)\n",
        "    value.instance_only_missing\n",
        "  end\n",
        "end\n",
        "LoadParamCollision.new.load(\"cart.nes\")\n",
        "LoadParamCollision.load(LoadParamConfig.new)\n",
    );
    let rbs_source = concat!(
        "class LoadParamConfig\n",
        "end\n",
        "class LoadParamCollision\n",
        "  def load: (String) -> Integer\n",
        "  def self.load: (LoadParamConfig) -> Integer\n",
        "  def self.consume: (LoadParamConfig) -> void\n",
        "end\n",
        "class OppositeInstanceSignature\n",
        "  def load: (String) -> String\n",
        "end\n",
        "class OppositeSingletonSignature\n",
        "  def self.load: (LoadParamConfig) -> String\n",
        "end\n",
    );
    let mut workspace_registry = TypeRegistry::new();
    tyda::rbs::import::load_rbs_string(rbs_source, &mut workspace_registry);

    for compact in [false, true] {
        let actual = diagnostics_with_registry(source, Some(&workspace_registry), compact);
        let missing_methods: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
            .collect();

        assert!(
            missing_methods.contains(&(10, "LoadParamConfig#singleton_only_missing")),
            "compact={compact}: singleton param should use the singleton RBS signature: {missing_methods:?}"
        );
        assert!(
            !missing_methods.contains(&(10, "String#singleton_only_missing")),
            "compact={compact}: Kernel#load's String signature must not leak into the singleton method: {missing_methods:?}"
        );
        assert!(
            !missing_methods
                .iter()
                .any(|(line, _)| matches!(line, 18 | 23)),
            "compact={compact}: a signature from the opposite dispatch kind must not leak: {missing_methods:?}"
        );

        let argument_mismatches: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "argument_type_mismatch")
            .map(|diagnostic| (diagnostic.line, diagnostic.message.as_str()))
            .collect();
        assert!(
            argument_mismatches.iter().any(|(line, message)| {
                *line == 5 && message.contains("String") && message.contains("LoadParamConfig")
            }),
            "compact={compact}: instance parameter should resolve to String: {argument_mismatches:?}"
        );
        assert!(
            !argument_mismatches.iter().any(|(line, _)| *line == 12),
            "compact={compact}: singleton parameter should resolve to LoadParamConfig: {argument_mismatches:?}"
        );

        let return_mismatches: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "return_type_mismatch")
            .map(|diagnostic| (diagnostic.line, diagnostic.message.as_str()))
            .collect();
        assert!(
            return_mismatches
                .iter()
                .any(|(_, message)| message.contains("String")),
            "compact={compact}: instance return should resolve to String: {return_mismatches:?}"
        );
        assert!(
            return_mismatches
                .iter()
                .any(|(_, message)| message.contains("LoadParamConfig")),
            "compact={compact}: singleton return should resolve to LoadParamConfig: {return_mismatches:?}"
        );
    }

    let singleton_hover_offset = source.find("conf.singleton_only_missing").unwrap();
    let instance_hover_offset = source.find("LoadParamCollision.consume(path)").unwrap()
        + "LoadParamCollision.consume(".len();
    let vendor_rbs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/rbs");
    let lazy_loader =
        LazyRbsLoader::from_rbs_roots(vec![vendor_rbs.join("core"), vendor_rbs.join("stdlib")]);
    for compact in [false, true] {
        let options = AnalysisOptions {
            rails_mode: false,
            dsl_activation: DslActivation::default(),
            project_versions: ProjectVersions::default(),
            project_root: None,
        };
        let snapshot = if compact {
            analyze_cli_diagnostic_target_snapshot_timed(
                source,
                Some(&workspace_registry),
                &lazy_loader,
                None,
                "optional_nil_guard.rb",
                options,
                true,
            )
            .0
        } else {
            analyze_source_for_display(
                source,
                Some(&workspace_registry),
                Some(&lazy_loader),
                None,
                Some("optional_nil_guard.rb"),
                options,
            )
            .0
        };
        let instance_hover = snapshot
            .hover_at(
                source,
                instance_hover_offset,
                &lazy_loader,
                Some(&workspace_registry),
            )
            .unwrap();
        assert_eq!(
            instance_hover.ty.to_string(),
            "String",
            "compact={compact}: hover should resolve the instance method parameter"
        );
        let singleton_hover = snapshot
            .hover_at(
                source,
                singleton_hover_offset,
                &lazy_loader,
                Some(&workspace_registry),
            )
            .unwrap();
        assert_eq!(
            singleton_hover.ty.to_string(),
            "LoadParamConfig",
            "compact={compact}: hover should resolve the singleton method parameter"
        );
    }
}

#[test]
fn keyword_param_refs_use_enclosing_dispatch_for_same_named_methods() {
    let source = concat!(
        "class KeywordParamConfig\n",
        "end\n",
        "class KeywordParamCollision\n",
        "  def load(value:)\n",
        "    if value\n",
        "      value.instance_keyword_missing\n",
        "    end\n",
        "  end\n",
        "  def self.load(value:)\n",
        "    if value\n",
        "      value.singleton_keyword_missing\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let rbs_source = concat!(
        "class KeywordParamConfig\n",
        "end\n",
        "class KeywordParamCollision\n",
        "  def load: (value: String) -> void\n",
        "  def self.load: (value: KeywordParamConfig) -> void\n",
        "end\n",
    );
    let mut workspace_registry = TypeRegistry::new();
    tyda::rbs::import::load_rbs_string(rbs_source, &mut workspace_registry);

    for compact in [false, true] {
        let actual = diagnostics_with_registry(source, Some(&workspace_registry), compact);
        let missing_methods: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
            .collect();
        assert!(
            missing_methods.contains(&(6, "String#instance_keyword_missing")),
            "compact={compact}: instance keyword parameter should use its instance signature: {missing_methods:?}"
        );
        assert!(
            missing_methods.contains(&(11, "KeywordParamConfig#singleton_keyword_missing")),
            "compact={compact}: singleton keyword parameter should use its singleton signature: {missing_methods:?}"
        );
        assert!(
            !missing_methods.iter().any(|(line, method)| {
                (*line == 6 && method.starts_with("KeywordParamConfig#"))
                    || (*line == 11 && method.starts_with("String#"))
            }),
            "compact={compact}: same-named opposite-dispatch signature must not leak: {missing_methods:?}"
        );
    }
}

#[test]
fn local_singleton_param_refs_require_a_proven_signature_owner() {
    let source = concat!(
        "class LocalSingletonSelfReceiver\n",
        "  def self.define\n",
        "    receiver = self\n",
        "    def receiver.load(value)\n",
        "      if value\n",
        "        value.singleton_only_missing\n",
        "      end\n",
        "    end\n",
        "    receiver.load(\"text\")\n",
        "  end\n",
        "end\n",
        "class LocalSingletonExternalOwner\n",
        "end\n",
        "class LocalSingletonOwnerMismatch\n",
        "  def self.define\n",
        "    receiver = LocalSingletonExternalOwner\n",
        "    def receiver.load(value)\n",
        "      if value\n",
        "        value.singleton_only_missing\n",
        "      end\n",
        "    end\n",
        "  end\n",
        "end\n",
        "class LocalSingletonObjectReceiver\n",
        "  def self.define\n",
        "    receiver = new\n",
        "    def receiver.load(value)\n",
        "      if value\n",
        "        value.singleton_only_missing\n",
        "      end\n",
        "    end\n",
        "    receiver.load(new)\n",
        "  end\n",
        "end\n",
        "class LocalSingletonUnknownReceiver\n",
        "  def self.define\n",
        "    receiver = unknown_receiver\n",
        "    def receiver.load(value)\n",
        "      if value\n",
        "        value.singleton_only_missing\n",
        "      end\n",
        "    end\n",
        "    receiver.load(\"text\")\n",
        "  end\n",
        "end\n",
    );
    let rbs_source = concat!(
        "class LocalSingletonSelfReceiver\n",
        "  def load: (Integer) -> void\n",
        "  def self.load: (String) -> void\n",
        "end\n",
        "class LocalSingletonExternalOwner\n",
        "  def self.load: (Symbol) -> void\n",
        "end\n",
        "class LocalSingletonOwnerMismatch\n",
        "  def load: (Integer) -> void\n",
        "  def self.load: (String) -> void\n",
        "end\n",
        "class LocalSingletonObjectReceiver\n",
        "  def load: (Integer) -> void\n",
        "  def self.load: (String) -> void\n",
        "end\n",
        "class LocalSingletonUnknownReceiver\n",
        "  def load: (Integer) -> void\n",
        "  def self.load: (String) -> void\n",
        "end\n",
    );
    let mut workspace_registry = TypeRegistry::new();
    tyda::rbs::import::load_rbs_string(rbs_source, &mut workspace_registry);

    for compact in [false, true] {
        let actual = diagnostics_with_registry(source, Some(&workspace_registry), compact);
        let missing_methods: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
            .collect();
        assert!(
            missing_methods.contains(&(6, "String#singleton_only_missing")),
            "compact={compact}: singleton-method `self` must use its class singleton signature: {missing_methods:?}"
        );
        assert!(
            !missing_methods.contains(&(6, "Integer#singleton_only_missing")),
            "compact={compact}: singleton-method `self` must not bind the instance signature: {missing_methods:?}"
        );
        assert!(
            !missing_methods
                .iter()
                .any(|(line, _)| matches!(line, 19 | 29 | 40)),
            "compact={compact}: object, unknown, or mismatched-owner receivers must not borrow a same-named class signature: {missing_methods:?}"
        );
    }
}

#[test]
fn param_ref_dispatch_follows_same_kind_ancestors_and_rejects_opposite_kind() {
    let source = concat!(
        "class ParamRefSingletonBase\n",
        "  def self.define\n",
        "    receiver = self\n",
        "    def receiver.call(value)\n",
        "      if value\n",
        "        value.singleton_ancestor_missing\n",
        "      end\n",
        "    end\n",
        "    receiver.call(\"text\")\n",
        "  end\n",
        "end\n",
        "class ParamRefSingletonChild < ParamRefSingletonBase\n",
        "end\n",
        "class ParamRefOppositeBase\n",
        "  def call(value)\n",
        "    if value\n",
        "      value.singleton_opposite_missing\n",
        "    end\n",
        "  end\n",
        "end\n",
        "class ParamRefOppositeChild < ParamRefOppositeBase\n",
        "  def self.define\n",
        "    receiver = self\n",
        "    def receiver.call(value)\n",
        "      if value\n",
        "        value.singleton_opposite_missing\n",
        "      end\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let rbs_source = concat!(
        "class ParamRefSingletonBase\n",
        "  def call: (Integer) -> void\n",
        "  def self.call: (String) -> void\n",
        "end\n",
        "class ParamRefSingletonChild < ParamRefSingletonBase\n",
        "end\n",
        "class ParamRefOppositeBase\n",
        "  def call: (Integer) -> void\n",
        "end\n",
        "class ParamRefOppositeChild < ParamRefOppositeBase\n",
        "end\n",
    );
    let mut workspace_registry = TypeRegistry::new();
    tyda::rbs::import::load_rbs_string(rbs_source, &mut workspace_registry);

    for compact in [false, true] {
        let actual = diagnostics_with_registry(source, Some(&workspace_registry), compact);
        let missing_methods: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
            .collect();
        assert!(
            missing_methods.contains(&(6, "String#singleton_ancestor_missing")),
            "compact={compact}: singleton dispatch should inherit the parent singleton signature: {missing_methods:?}"
        );
        assert!(
            !missing_methods.contains(&(6, "Integer#singleton_ancestor_missing")),
            "compact={compact}: inherited instance signature must not cross dispatch kinds: {missing_methods:?}"
        );
        assert!(
            !missing_methods.contains(&(26, "Integer#singleton_opposite_missing")),
            "compact={compact}: an instance-only ancestor signature must not bind to a singleton method: {missing_methods:?}"
        );
    }
}

#[test]
fn param_ref_dispatch_preserves_extend_and_prepend_owner_order() {
    let source = concat!(
        "module ParamRefExtendedMethods\n",
        "end\n",
        "class ParamRefExtendedReceiver\n",
        "  extend ParamRefExtendedMethods\n",
        "  def self.define\n",
        "    receiver = self\n",
        "    def receiver.call(value)\n",
        "      if value\n",
        "        value.singleton_extend_missing\n",
        "      end\n",
        "    end\n",
        "    receiver.call(\"text\")\n",
        "  end\n",
        "end\n",
        "module ParamRefPrependedMethods\n",
        "end\n",
        "class ParamRefPrependedReceiver\n",
        "  prepend ParamRefPrependedMethods\n",
        "  def run(value)\n",
        "    if value\n",
        "      value.instance_prepend_missing\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let rbs_source = concat!(
        "module ParamRefExtendedMethods\n",
        "  def call: (String) -> void\n",
        "end\n",
        "class ParamRefExtendedReceiver\n",
        "  extend ParamRefExtendedMethods\n",
        "  def call: (Integer) -> void\n",
        "end\n",
        "module ParamRefPrependedMethods\n",
        "  def run: (String) -> void\n",
        "end\n",
        "class ParamRefPrependedReceiver\n",
        "  prepend ParamRefPrependedMethods\n",
        "  def run: (Integer) -> void\n",
        "end\n",
    );
    let mut workspace_registry = TypeRegistry::new();
    tyda::rbs::import::load_rbs_string(rbs_source, &mut workspace_registry);

    for compact in [false, true] {
        let actual = diagnostics_with_registry(source, Some(&workspace_registry), compact);
        let missing_methods: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
            .collect();
        assert!(
            missing_methods.contains(&(9, "String#singleton_extend_missing")),
            "compact={compact}: class-object dispatch should follow `extend` owner order: {missing_methods:?}"
        );
        assert!(
            !missing_methods.contains(&(9, "Integer#singleton_extend_missing")),
            "compact={compact}: the class instance method must not override an extended method: {missing_methods:?}"
        );
        assert!(
            missing_methods.contains(&(21, "String#instance_prepend_missing")),
            "compact={compact}: instance dispatch should preserve Ruby prepend precedence: {missing_methods:?}"
        );
        assert!(
            !missing_methods.contains(&(21, "Integer#instance_prepend_missing")),
            "compact={compact}: the prepended method owner must precede the class method: {missing_methods:?}"
        );
    }
}

#[test]
fn local_singleton_param_context_keeps_explicit_self_call_dispatch() {
    let source = concat!(
        "class LocalExplicitSelfDispatch\n",
        "  def self.define\n",
        "    receiver = self\n",
        "    def receiver.load(value)\n",
        "      self.load(value)\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let rbs_source = concat!(
        "class LocalExplicitSelfDispatch\n",
        "  def load: (Integer) -> void\n",
        "  def self.load: (String) -> void\n",
        "end\n",
    );
    let mut workspace_registry = TypeRegistry::new();
    tyda::rbs::import::load_rbs_string(rbs_source, &mut workspace_registry);

    for compact in [false, true] {
        let actual = diagnostics_with_registry(source, Some(&workspace_registry), compact);
        let mismatches: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "argument_type_mismatch")
            .map(|diagnostic| (diagnostic.line, diagnostic.message.as_str()))
            .collect();
        assert!(
            !mismatches.iter().any(|(line, _)| *line == 5),
            "compact={compact}: explicit self inside a class-object singleton method should use the singleton signature: {mismatches:?}"
        );
    }
}

#[test]
fn singleton_ivar_write_from_dup_keeps_the_receiver_type_in_local_flow() {
    let source = concat!(
        "class SingletonConfigFlow\n",
        "  @defaults = {}\n",
        "  @config = nil\n",
        "  def self.load\n",
        "    @config = @defaults.dup\n",
        "    @config.merge!({})\n",
        "  end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let false_positive_nil_receivers: Vec<_> = actual
        .iter()
        .filter(|diagnostic| {
            diagnostic.code == "missing_method" && diagnostic.unresolved_method == "NilClass#merge!"
        })
        .collect();

    assert!(
        false_positive_nil_receivers.is_empty(),
        "the local dup result is a Hash: {false_positive_nil_receivers:?}"
    );
}

#[test]
fn untracked_ivar_nil_and_known_union_members_remain_diagnosable() {
    let source = concat!(
        "class IvarDiagnosticTarget\n",
        "end\n",
        "class IvarDiagnosticFlow\n",
        "  def initialize\n",
        "    @receiver = nil\n",
        "  end\n",
        "  def assign\n",
        "    @receiver = IvarDiagnosticTarget.new\n",
        "  end\n",
        "  def read\n",
        "    @receiver.missing_method\n",
        "  end\n",
        "  def local_nil\n",
        "    @value = nil\n",
        "    @value.missing_method\n",
        "  end\n",
        "  def nil_factory = nil\n",
        "  def call_nil_factory\n",
        "    @value = nil_factory\n",
        "    @value.missing_method\n",
        "  end\n",
        "  def direct_nil\n",
        "    nil.missing_method\n",
        "  end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let missing_methods: Vec<_> = actual
        .iter()
        .filter(|diagnostic| diagnostic.code == "missing_method")
        .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
        .collect();

    assert!(
        missing_methods.contains(&(11, "IvarDiagnosticTarget#missing_method")),
        "the known non-nil union member remains diagnosable: {missing_methods:?}"
    );
    assert!(
        missing_methods.contains(&(11, "NilClass#missing_method")),
        "the ivar can be read before its later assignment: {missing_methods:?}"
    );
    assert_eq!(
        missing_methods
            .iter()
            .filter(|(_, method)| *method == "NilClass#missing_method")
            .count(),
        4,
        "local nil facts, the untracked ivar, a nil-returning call, and a literal nil remain diagnosable: {missing_methods:?}"
    );
}

#[test]
fn a_truthy_guard_narrows_an_untracked_ivar_union_without_making_it_constant() {
    let source = concat!(
        "class GuardedIvarValue\n",
        "end\n",
        "class GuardedIvarFlow\n",
        "  def initialize\n",
        "    @value = nil\n",
        "  end\n",
        "  def assign\n",
        "    @value = GuardedIvarValue.new\n",
        "  end\n",
        "  def read\n",
        "    if @value\n",
        "      @value.only_in_truthy_branch\n",
        "    end\n",
        "  end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let missing_methods: Vec<_> = actual
        .iter()
        .filter(|diagnostic| diagnostic.code == "missing_method")
        .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
        .collect();

    assert!(
        missing_methods.contains(&(12, "GuardedIvarValue#only_in_truthy_branch")),
        "the truthy branch keeps the non-nil ivar type: {missing_methods:?}"
    );
    assert!(
        !missing_methods.contains(&(12, "NilClass#only_in_truthy_branch")),
        "the nil member is removed by the same-method guard: {missing_methods:?}"
    );
}

#[test]
fn later_writes_in_a_case_do_not_invalidate_earlier_ivar_reads() {
    let source = concat!(
        "class CaseIvarEvaluationOrder\n",
        "  def update(event)\n",
        "    @comma = \"(\"\n",
        "    if @comma\n",
        "      case event\n",
        "      when :append\n",
        "        @comma << \")\"\n",
        "      end\n",
        "      @comma = nil\n",
        "      @comma.upcase\n",
        "    end\n",
        "  end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let missing_methods: Vec<_> = actual
        .iter()
        .filter(|diagnostic| diagnostic.code == "missing_method")
        .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
        .collect();

    assert!(
        !missing_methods.contains(&(7, "NilClass#<<")),
        "the String fact is valid before the later case branch write: {missing_methods:?}"
    );
    assert!(
        missing_methods.contains(&(10, "NilClass#upcase")),
        "the explicit nil write invalidates the fact for later reads: {missing_methods:?}"
    );
}

#[test]
fn hash_seeded_inject_keeps_its_receiver_in_nested_blocks() {
    let source = concat!(
        "class InjectMergeFlow\n",
        "  def self.call(params)\n",
        "    if params.is_a?(Hash) && params.key?(:keywords)\n",
        "      attributes = params.keys\n",
        "      params[:keywords].each_with_index do |keywords, index|\n",
        "        next if keywords.empty?\n",
        "        attributes.inject({}) do |hash, key|\n",
        "          hash[key.to_s] = keywords[index].to_s\n",
        "          hash\n",
        "        end.merge('keywords' => keywords)\n",
        "      end\n",
        "    end\n",
        "  end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let nil_merge_calls: Vec<_> = actual
        .iter()
        .filter(|diagnostic| {
            diagnostic.code == "missing_method" && diagnostic.unresolved_method == "NilClass#merge"
        })
        .collect();

    assert!(
        nil_merge_calls.is_empty(),
        "Array#inject with a Hash seed returns the accumulator: {nil_merge_calls:?}"
    );
}

#[test]
fn only_nonempty_all_class_guards_narrow_the_first_array_element() {
    let source = concat!(
        "class ArrayFirstGuardDiagnostics\n",
        "  #: (Hash[Symbol, (Hash[Symbol, Integer] | nil)]) -> untyped\n",
        "  def checked_values(value)\n",
        "    if value.values.any? && value.values.all?(Hash)\n",
        "      value = value.values.first\n",
        "      value.fetch(:id)\n",
        "    end\n",
        "  end\n",
        "  #: (Hash[Symbol, (Hash[Symbol, Integer] | nil)]) -> untyped\n",
        "  def any_only(value)\n",
        "    if value.values.any?\n",
        "      value = value.values.first\n",
        "      value.fetch(:id)\n",
        "    end\n",
        "  end\n",
        "  #: (Hash[Symbol, (Hash[Symbol, Integer] | nil)]) -> untyped\n",
        "  def all_only(value)\n",
        "    if value.values.all?(Hash)\n",
        "      value = value.values.first\n",
        "      value.fetch(:id)\n",
        "    end\n",
        "  end\n",
        "  #: (Hash[Symbol, (Hash[Symbol, Integer] | nil)]) -> untyped\n",
        "  def cleared_after_guard(value)\n",
        "    if value.values.any? && value.values.all?(Hash)\n",
        "      value.clear\n",
        "      value = value.values.first\n",
        "      value.fetch(:id)\n",
        "    end\n",
        "  end\n",
        "  #: (Hash[Symbol, (Hash[Symbol, Integer] | nil)]) -> untyped\n",
        "  def any_block_only(value)\n",
        "    if value.values.any? { |item| item.is_a?(Hash) }\n",
        "      value = value.values.first\n",
        "      value.fetch(:id)\n",
        "    end\n",
        "  end\n",
        "end\n",
    );

    for compact in [false, true] {
        let actual = diagnostics(source, compact);
        let nil_key_lines: Vec<_> = actual
            .iter()
            .filter(|diagnostic| {
                diagnostic.code == "missing_method"
                    && diagnostic.unresolved_method == "NilClass#fetch"
            })
            .map(|diagnostic| diagnostic.line)
            .collect();

        assert_eq!(
            nil_key_lines,
            [13, 20, 28, 35],
            "compact={compact}: only the paired, side-effect-free guard narrows the first element: {actual:?}"
        );
    }
}

#[test]
fn shellwords_extension_resolves_after_method_local_require() {
    let source = concat!(
        "def escaped\n",
        "  require \"shellwords\"\n",
        "  \"tool name\".shellescape\n",
        "end\n",
        "escaped\n",
    );
    let actual = diagnostics(source, false);
    assert!(
        !actual.iter().any(|diagnostic| {
            diagnostic.code == "missing_method"
                && diagnostic.unresolved_method == "String#shellescape"
        }),
        "method-local require should load Shellwords before the call: {actual:?}"
    );
}

#[test]
fn direct_ivar_guarded_root_call_ignores_nil_from_later_writer_only() {
    let source = concat!(
        "class Resource\n",
        "  def close; end\n",
        "end\n",
        "class WriterAfterReader\n",
        "  def initialize\n",
        "    @resource = nil\n",
        "  end\n",
        "  def read\n",
        "    if @resource\n",
        "      @resource.close\n",
        "    end\n",
        "  end\n",
        "  def write\n",
        "    @resource = Resource.new\n",
        "  end\n",
        "end\n",
        "class WriterBeforeReader\n",
        "  def initialize\n",
        "    @resource = nil\n",
        "  end\n",
        "  def write\n",
        "    @resource = Resource.new\n",
        "  end\n",
        "  def read\n",
        "    if @resource\n",
        "      @resource.close\n",
        "    end\n",
        "  end\n",
        "end\n",
        "class OtherReceiver\n",
        "end\n",
        "class NonNilConcreteControl\n",
        "  def initialize\n",
        "    @resource = OtherReceiver.new\n",
        "  end\n",
        "  def read\n",
        "    if @resource\n",
        "      @resource.close\n",
        "    end\n",
        "  end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let nil_close_lines: Vec<_> = actual
        .iter()
        .filter(|diagnostic| {
            diagnostic.code == "missing_method" && diagnostic.unresolved_method == "NilClass#close"
        })
        .map(|diagnostic| diagnostic.line)
        .collect();

    assert!(
        !nil_close_lines.contains(&10),
        "a direct ivar guard proves the writer-after-reader root call is non-nil: {nil_close_lines:?}"
    );
    assert!(
        !nil_close_lines.contains(&26),
        "writer-before-reader remains free of nil diagnostics: {nil_close_lines:?}"
    );
    assert!(
        actual.iter().any(|diagnostic| {
            diagnostic.code == "missing_method"
                && diagnostic.line == 38
                && diagnostic.unresolved_method == "OtherReceiver#close"
        }),
        "the direct call still reports a missing method for a concrete non-nil receiver: {actual:?}"
    );
}

#[test]
fn same_call_argument_mutation_keeps_nil_warning_after_direct_ivar_guard() {
    let source = concat!(
        "class Resource\n",
        "  def close; end\n",
        "end\n",
        "class SameCallArgumentMutation\n",
        "  def initialize\n",
        "    @resource = nil\n",
        "  end\n",
        "  def read\n",
        "    if @resource\n",
        "      consume(clear_resource, @resource.close)\n",
        "    end\n",
        "  end\n",
        "  def clear_resource\n",
        "    @resource = nil\n",
        "    true\n",
        "  end\n",
        "  def write_resource\n",
        "    @resource = Resource.new\n",
        "  end\n",
        "  def consume(first, second); end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let nil_close_lines: Vec<_> = actual
        .iter()
        .filter(|diagnostic| {
            diagnostic.code == "missing_method" && diagnostic.unresolved_method == "NilClass#close"
        })
        .map(|diagnostic| diagnostic.line)
        .collect();

    assert!(
        nil_close_lines.contains(&10),
        "the first argument can clear @resource before the second argument is evaluated: {nil_close_lines:?}"
    );
}

#[test]
fn is_a_guard_refines_instance_variable_call_receiver() {
    let source = concat!(
        "class FlowBase\n",
        "  end\n",
        "class FlowChild < FlowBase\n",
        "  def child_only = \"child\"\n",
        "  end\n",
        "class IvarIsAGuard\n",
        "  def initialize\n",
        "    @value = FlowBase.new\n",
        "  end\n",
        "  def unguarded\n",
        "    @value.child_only\n",
        "  end\n",
        "  def guarded\n",
        "    if @value.is_a?(FlowChild)\n",
        "      value = [@value.child_only, self.is_a?(IvarIsAGuard)]\n",
        "      value\n",
        "    end\n",
        "  end\n",
        "end\n",
    );

    let actual = diagnostics(source, false);
    let child_method_diagnostics: Vec<_> = actual
        .iter()
        .filter(|diagnostic| {
            diagnostic.code == "missing_method"
                && diagnostic.unresolved_method.ends_with("#child_only")
        })
        .collect();
    assert_eq!(
        child_method_diagnostics.len(),
        1,
        "the unguarded call should remain, while the call guarded by is_a? should be narrowed: {actual:?}"
    );
    assert_eq!(child_method_diagnostics[0].line, 11);
}

#[test]
fn lambdas_see_locals_of_the_enclosing_class_body_and_top_level() {
    let source = r#"
class CapturedByLambda
  class << self
    attr_accessor :filter
  end

  pattern = /a/
  self.filter = lambda { |value| pattern.match?(value) }
end

top_level_pattern = /a/
TOP_LEVEL_FILTER = lambda { |value| top_level_pattern.match?(value) }
"#;
    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(found.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn deferred_repeat_count_does_not_report_missing_join() {
    let source = r#"
class RepeatedTokens
  def joined(tokens) = (["entry"] * tokens.size).join(" ")

  def joined_param(count)
    (["entry"] * count).join(" ")
  end
end
"#;
    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(found.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn ivar_from_initialize_param_does_not_read_as_the_callers_param() {
    let source = r#"
class LocalAlias
  def initialize(app)
    @app = app
  end

  def request(method)
    app = @app
    app.call(method)
  end

  def run
    request("GET")
  end
end

class DefaultedIvar
  def initialize(root, app = nil)
    @app = app || Object.new
  end

  def list(env, path)
    return @app.call(env) if path
  end

  def run(env)
    list(env, "path")
  end
end
"#;

    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(
            !found
                .iter()
                .any(|diagnostic| diagnostic.message.contains("not found for `String`")),
            "compact={compact}: {found:?}"
        );
    }
}

#[test]
fn respond_to_guard_on_the_left_of_and_covers_the_right() {
    let source = r#"
class GuardedNote
end

class GuardedCaller
  def run(note)
    note.respond_to?(:zork) && note.zork
  end

  def call_run
    run(GuardedNote.new)
  end
end
"#;
    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(found.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn class_object_answers_methods_declared_by_class() {
    let source = r#"
class Strategy
end

class KeywordDefault
  def initialize(strategy: Strategy)
    strategy.new
  end
end

class PositionalDefault
  def run(strategy = Strategy)
    strategy.new
  end
end
"#;
    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(found.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn struct_classes_answer_methods_declared_by_struct() {
    let source = r#"
Pair = Struct.new(:left, :right)

class PairBuilder
  def build(flag)
    value = pair_or_hash(flag)
    if value.is_a?(Hash) && value[:left]
      value
    end
  end

  def pair_or_hash(flag)
    return { left: 1 } if flag

    Pair.new(1, 2)
  end

  def call_build
    build(true)
  end
end
"#;
    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(found.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn template_method_defined_by_a_subclass_is_not_missing_on_self() {
    let source = r#"
class TemplateBase
  def run
    step
  end
end

class TemplateChild < TemplateBase
  def step
    1
  end
end

"#;
    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(
            !found.iter().any(|d| d.message.contains("`step`")),
            "compact={compact}: {found:?}"
        );
    }
}

#[test]
fn method_absent_from_every_subclass_stays_missing() {
    let source = r#"
class ClosedBase
end

class ClosedChild < ClosedBase
  def other
    1
  end
end

class ClosedCaller
  def go
    ClosedBase.new.missing_everywhere
  end
end
"#;
    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(
            found
                .iter()
                .any(|d| d.message.contains("missing_everywhere")),
            "compact={compact}: {found:?}"
        );
    }
}

#[test]
fn nil_guard_on_a_self_call_covers_later_reads() {
    let source = r#"
class GuardedReader
  def name
    rand > 1 ? "a" : nil
  end

  def run
    return false unless name

    name.upcase
  end
end
"#;
    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(found.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn unknown_block_values_are_not_nil_in_a_body_with_rescue() {
    let source = r#"
class RescuingBlock
  def run(items)
    items.each do |item|
      Integer(item)
    rescue ArgumentError
      item.start_with?("x")
    end
  end

  def call_run
    run(["a"])
  end
end
"#;
    for compact in [true, false] {
        let found = diagnostics(source, compact);
        assert!(found.is_empty(), "compact={compact}: {found:?}");
    }
}

// Known issues: each source is correct Ruby, but a nil diagnostic is still
// reported. When a case stops reporting it, move it to a regular test that
// asserts no diagnostic.
#[test]
fn ivar_guard_narrows_before_later_methods_write_the_ivar() {
    let source = concat!(
        "class IvarNestedGuard\n",
        "  def run(flag)\n",
        "    if @buffer\n",
        "      @buffer << \"x\" if flag\n",
        "    end\n",
        "    @buffer = nil\n",
        "  end\n",
        "  def start = @buffer = +\",\"\n",
        "end\n",
        "class IvarModifierGuard\n",
        "  def run\n",
        "    @b << \"x\" if @b\n",
        "  end\n",
        "  def start = @b = \"x\"\n",
        "  def stop = @b = nil\n",
        "end\n",
    );
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert!(
            !missing.iter().any(|(_, method)| method == "NilClass#<<"),
            "the truthy guard removes nil before the writers are walked: {missing:?}"
        );
    }
}

#[test]
fn self_facts_survive_code_that_does_not_write_them() {
    let cases = [
        (
            "an ivar assigned in the method keeps its value across a self call",
            concat!(
                "class IvarAfterCall\n",
                "  def initialize = @items = nil\n",
                "  def run\n",
                "    @items = [1]\n",
                "    helper\n",
                "    @items.empty?\n",
                "  end\n",
                "  def helper = 1\n",
                "end\n",
            ),
            "NilClass#empty?",
        ),
        (
            "a reader nil guard reaches a block in the same method",
            concat!(
                "class ReaderGuardInBlock\n",
                "  attr_reader :mime\n",
                "  def initialize(mime) = @mime = mime\n",
                "  def run\n",
                "    return false unless mime\n",
                "    [\"a\"].any? { |prefix| mime.start_with?(prefix) }\n",
                "  end\n",
                "end\n",
                "ReaderGuardInBlock.new(nil)\n",
                "ReaderGuardInBlock.new(\"x\")\n",
            ),
            "NilClass#start_with?",
        ),
        (
            "an ivar nil guard survives a self call that does not write it",
            concat!(
                "class GuardedIvarAfterCall\n",
                "  def run\n",
                "    return unless @conn\n",
                "    helper\n",
                "    @conn.close\n",
                "  end\n",
                "  def helper = 1\n",
                "  def open = @conn = File.open(\"x\")\n",
                "  def reset = @conn = nil\n",
                "end\n",
            ),
            "NilClass#close",
        ),
    ];

    for (name, source, method) in cases {
        for compact in [false, true] {
            let missing = missing_methods_in(source, compact);
            assert!(
                !missing.iter().any(|(_, missing)| missing == method),
                "{name} (compact: {compact}): {missing:?}"
            );
        }
    }
}

#[test]
fn self_facts_end_where_code_may_write_them() {
    let cases = [
        (
            "a self call that writes the ivar",
            concat!(
                "class DirectWrite\n",
                "  def run\n",
                "    return unless @conn\n",
                "    reset\n",
                "    @conn.close\n",
                "  end\n",
                "  def reset = @conn = nil\n",
                "  def open = @conn = File.open(\"x\")\n",
                "end\n",
            ),
        ),
        (
            "a self call that writes the ivar through another self call",
            concat!(
                "class NestedWrite\n",
                "  def run\n",
                "    return unless @conn\n",
                "    helper\n",
                "    @conn.close\n",
                "  end\n",
                "  def helper = reset\n",
                "  def reset = @conn = nil\n",
                "  def open = @conn = File.open(\"x\")\n",
                "end\n",
            ),
        ),
        (
            "a block that writes the ivar",
            concat!(
                "class BlockWrite\n",
                "  def run\n",
                "    return unless @conn\n",
                "    [1].each { @conn = nil }\n",
                "    @conn.close\n",
                "  end\n",
                "  def open = @conn = File.open(\"x\")\n",
                "end\n",
            ),
        ),
        (
            "a block that calls a method writing the reader's ivar",
            concat!(
                "class ReaderBlockWrite\n",
                "  attr_reader :mime\n",
                "  def initialize(mime) = @mime = mime\n",
                "  def run\n",
                "    return false unless mime\n",
                "    [\"a\"].each { |prefix| clear }\n",
                "    mime.start_with?(\"a\")\n",
                "  end\n",
                "  def clear = @mime = nil\n",
                "end\n",
                "ReaderBlockWrite.new(\"x\")\n",
            ),
        ),
    ];
    for (name, source) in cases {
        for compact in [false, true] {
            let missing = missing_methods_in(source, compact);
            assert!(
                missing
                    .iter()
                    .any(|(_, method)| method.starts_with("NilClass#")),
                "{name} (compact: {compact}): {missing:?}"
            );
        }
    }
}

#[test]
fn attr_writer_value_reaches_the_ivar() {
    let source = concat!(
        "class WriterCall\n",
        "  attr_writer :conn\n",
        "  def open = @conn = File.open(\"x\")\n",
        "  def run\n",
        "    self.conn = nil\n",
        "    @conn.close\n",
        "  end\n",
        "end\n",
    );
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert_eq!(
            missing,
            [(6, "NilClass#close".to_string())],
            "compact: {compact}"
        );
    }
}

#[test]
fn index_or_write_with_call_key_keeps_the_key() {
    let kept = [
        concat!(
            "class Grouping\n",
            "  def run(item)\n",
            "    groups = {}\n",
            "    groups[item.key] ||= []\n",
            "    groups[item.key] << item\n",
            "  end\n",
            "end\n",
        ),
        concat!(
            "class Grouping\n",
            "  def run(items)\n",
            "    @groups = {}\n",
            "    items.each do |item|\n",
            "      @groups[item.key] ||= []\n",
            "      @groups[item.key] << item\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    ];
    for source in kept {
        for compact in [false, true] {
            let missing = missing_methods_in(source, compact);
            assert!(
                missing.is_empty(),
                "compact: {compact}: {missing:?}\n{source}"
            );
        }
    }
    // Another `item` may have another key.
    let changed = concat!(
        "class Grouping\n",
        "  def run(item, other)\n",
        "    groups = {}\n",
        "    groups[item.key] ||= []\n",
        "    item = other\n",
        "    groups[item.key] << item\n",
        "  end\n",
        "end\n",
    );
    assert!(
        missing_methods_in(changed, false)
            .iter()
            .any(|(_, method)| method == "NilClass#<<")
    );
}

#[test]
fn computed_define_method_names_are_not_reported_missing() {
    let cases = [
        (
            "names from a small integer range",
            concat!(
                "class Flag\n",
                "  (1..3).each { |v| define_method(\"mode_#{v}?\") { v } }\n",
                "end\n",
                "class User\n",
                "  def run = Flag.new.mode_2?\n",
                "end\n",
            ),
        ),
        (
            "names the source does not show",
            concat!(
                "class Flag\n",
                "  NAMES.each { |name| define_method(name) { 1 } }\n",
                "end\n",
                "class User\n",
                "  def run = Flag.new.anything\n",
                "end\n",
            ),
        ),
    ];
    for (name, source) in cases {
        for compact in [false, true] {
            let missing = missing_methods_in(source, compact);
            assert!(
                missing.is_empty(),
                "{name} (compact: {compact}): {missing:?}"
            );
        }
    }
}

fn missing_methods_in(source: &str, compact: bool) -> Vec<(u32, String)> {
    diagnostics(source, compact)
        .into_iter()
        .filter(|diagnostic| diagnostic.code == "missing_method")
        .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method))
        .collect()
}

#[test]
fn class_new_block_runs_on_the_new_class() {
    let source = concat!(
        "class EventBase\n",
        "  def self.attribute(name) = name\n",
        "end\n",
        "class EventRegistry\n",
        "  def self.define\n",
        "    Class.new(EventBase) do\n",
        "      attribute :agent\n",
        "    end\n",
        "  end\n",
        "  def self.broken = attribute(:agent)\n",
        "end\n",
    );
    for compact in [false, true] {
        assert_eq!(
            missing_methods_in(source, compact),
            [(10, "EventRegistry#attribute".to_string())],
            "compact={compact}"
        );
    }
}

#[test]
fn splatted_partition_assigns_both_arrays() {
    let source = concat!(
        "class SplatPartition\n",
        "  def run(xs)\n",
        "    ok, bad = *xs.partition(&:odd?)\n",
        "    ok.empty? || bad.empty?\n",
        "  end\n",
        "  def go = run([1, 2])\n",
        "end\n",
    );
    for compact in [false, true] {
        assert_eq!(missing_methods_in(source, compact), [], "compact={compact}");
    }
}

#[test]
fn hash_key_written_after_a_fallback_default_is_known() {
    let source = concat!(
        "class SerializerOptions\n",
        "  def merge(options = nil)\n",
        "    options = options&.dup || {}\n",
        "    options[:except] = Array(options[:except]).dup\n",
        "    options[:except].concat([:secret])\n",
        "  end\n",
        "end\n",
    );
    for compact in [false, true] {
        assert_eq!(missing_methods_in(source, compact), [], "compact={compact}");
    }
}

#[test]
fn ivar_read_after_an_object_assignment_uses_the_written_value() {
    let source = concat!(
        "class Setting\n",
        "  def save = true\n",
        "end\n",
        "class SettingStore\n",
        "  def self.find_cached = [Setting.new].find { |setting| setting }\n",
        "  def self.build(level) = Setting.new\n",
        "end\n",
        "class SettingOwner\n",
        "  def cached\n",
        "    @setting = SettingStore.find_cached\n",
        "  end\n",
        "  def setting\n",
        "    @setting = SettingStore.build(1)\n",
        "    @setting.save\n",
        "  end\n",
        "  def stale = @setting.save\n",
        "end\n",
    );
    for compact in [false, true] {
        assert_eq!(
            missing_methods_in(source, compact),
            [(16, "NilClass#save".to_string())],
            "compact={compact}"
        );
    }
}

#[test]
fn typed_block_walk_does_not_add_missing_method_warnings() {
    let source = concat!(
        "class BlockParamCalls\n",
        "  def accumulator = [1, 2].reduce(nil) { |found, x| found && found.id }\n",
        "  def literal = lambda { |item| item.nil? ? nil : item.id }\n",
        "  def element = [1].map { |n| n.succ }\n",
        "end\n",
    );

    for compact in [false, true] {
        let actual = diagnostics(source, compact);
        let missing_methods: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| diagnostic.unresolved_method.as_str())
            .collect();
        assert!(missing_methods.is_empty(), "compact={compact}: {actual:?}");
    }
}

#[test]
fn regexp_captures_do_not_report_nil_for_required_groups_or_gsub_blocks() {
    let source = concat!(
        "class CaptureUse\n",
        "  def required(text)\n",
        "    return unless text =~ /^(\\^+)/\n",
        "    $1.size\n",
        "  end\n",
        "  def in_gsub_block(body)\n",
        "    body = \"if \" + $1 if body =~ /\\Areturn unless (.*)/\n",
        "    body.gsub!(/^( *)x/) { $1.size.to_s }\n",
        "  end\n",
        "  def after_sub(text)\n",
        "    text = \"if \" + $1 if text =~ /\\A(x)?y/\n",
        "    text.size.to_s + $1.size.to_s if text.sub!(/([(]+)/, \"\")\n",
        "  end\n",
        "end\n",
        "CaptureUse.new.required(\"^\")\n",
        "CaptureUse.new.in_gsub_block(\"x\")\n",
        "CaptureUse.new.after_sub(\"x\")\n",
    );
    for compact in [false, true] {
        let found = diagnostics(source, compact);
        let missing: Vec<_> = found
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| diagnostic.unresolved_method.as_str())
            .collect();
        assert!(missing.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn ivar_hash_key_written_by_or_assign_is_present() {
    let source = concat!(
        "class Breadcrumbs\n",
        "  def add(link, location: :before)\n",
        "    @links ||= {}\n",
        "    @links[location] ||= []\n",
        "    @links[location] << link\n",
        "  end\n",
        "end\n",
        "Breadcrumbs.new.add(\"x\")\n",
    );
    for compact in [false, true] {
        let found = diagnostics(source, compact);
        let missing: Vec<_> = found
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| diagnostic.unresolved_method.as_str())
            .collect();
        assert!(missing.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn nil_subject_never_matches_a_class_when() {
    let source = concat!(
        "class Proj\n",
        "  include UnknownConcern\n",
        "  def namespace_id = 1\n",
        "end\n",
        "class ProjNs\n",
        "  include UnknownConcern\n",
        "  def parent_id = 1\n",
        "end\n",
        "class Ns\n",
        "  def ref(from = nil) = cross(from)\n",
        "  private def cross(from)\n",
        "    case from\n",
        "    when Proj then from.namespace_id\n",
        "    when ProjNs then from.parent_id\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    for compact in [false, true] {
        let found = diagnostics(source, compact);
        let missing: Vec<_> = found
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| diagnostic.unresolved_method.as_str())
            .collect();
        assert!(missing.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn class_name_case_narrows_the_subject_to_matching_classes() {
    let source = concat!(
        "class Acct\n",
        "  def id = 1\n",
        "end\n",
        "class Post\n",
        "  def id = 2\n",
        "end\n",
        "class Redirector\n",
        "  def initialize(flag) = @flag = flag\n",
        "  def object\n",
        "    @object ||= @flag ? Acct.new : (rand > 0.5 ? Post.new : nil)\n",
        "  end\n",
        "  def path\n",
        "    case object.class.name\n",
        "    when 'Acct' then object.id\n",
        "    end\n",
        "  end\n",
        "  def local_path(value)\n",
        "    item = value ? Acct.new : (value.nil? ? Post.new : nil)\n",
        "    case item.class.name\n",
        "    when 'Acct' then item.only_acct\n",
        "    when 'NilClass' then item.only_nil\n",
        "    end\n",
        "  end\n",
        "end\n",
        "Redirector.new(true).path\n",
        "Redirector.new(true).local_path(true)\n",
    );
    for compact in [false, true] {
        let mut missing = missing_methods_in(source, compact);
        missing.sort();
        assert_eq!(
            missing,
            [
                (20, "Acct#only_acct".to_string()),
                (21, "NilClass#only_nil".to_string()),
            ],
            "compact: {compact}"
        );
    }
}

#[test]
fn self_call_that_always_assigns_the_ivar_makes_it_non_nil() {
    let source = |create_body: &str| {
        format!(
            concat!(
                "class Acc\n",
                "  def self.find(u) = u ? new : nil\n",
                "  def suspended? = false\n",
                "end\n",
                "class Svc\n",
                "  def call(u)\n",
                "    @account = Acc.find(u)\n",
                "    create_account if @account.nil?\n",
                "    @account.suspended?\n",
                "  end\n",
                "  def create_account\n",
                "{}",
                "  end\n",
                "  def reset = @account = nil\n",
                "  def ping = 1\n",
                "end\n",
            ),
            create_body
        )
    };
    let non_nil = [
        ("a top-level write", "    @account = Acc.new\n"),
        (
            "a write followed by a call that does not write it",
            "    @account = Acc.new\n    ping\n",
        ),
    ];
    let maybe_nil = [
        ("a value that can be nil", "    @account = Acc.find(1)\n"),
        (
            "a return before the write",
            "    return if rand > 0.5\n    @account = Acc.new\n",
        ),
        (
            "a conditional write",
            "    @account = Acc.new if rand > 0.5\n",
        ),
        (
            "a later call that writes nil",
            "    @account = Acc.new\n    reset\n",
        ),
    ];
    for compact in [false, true] {
        for (name, body) in non_nil {
            let missing = missing_methods_in(&source(body), compact);
            assert!(
                missing.is_empty(),
                "{name} (compact: {compact}): {missing:?}"
            );
        }
        for (name, body) in maybe_nil {
            let missing = missing_methods_in(&source(body), compact);
            assert_eq!(
                missing,
                [(9, "NilClass#suspended?".to_string())],
                "{name} (compact: {compact})"
            );
        }
    }
}

#[test]
fn known_issue_predicate_self_call_does_not_narrow_the_ivar_it_checks() {
    let source = concat!(
        "class Acc\n",
        "  def self.find(u) = u ? new : nil\n",
        "  def local? = false\n",
        "  def suspend! = true\n",
        "end\n",
        "class Svc\n",
        "  def call(u)\n",
        "    @account = Acc.find(u)\n",
        "    queue_deletion! if not_yet_deleted?\n",
        "  end\n",
        "  def not_yet_deleted? = !@account.nil? && !@account.local?\n",
        "  def queue_deletion! = @account.suspend!\n",
        "end\n",
    );
    // Known issue: `queue_deletion!` only runs after `not_yet_deleted?` saw a non-nil
    // `@account`, so `NilClass#suspend!` should not be reported. Tyda does not carry what a
    // predicate method checks into the methods called under it.
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert_eq!(
            missing,
            [(12, "NilClass#suspend!".to_string())],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn known_issue_correlated_conditions_do_not_narrow_a_local() {
    let source = concat!(
        "class Mig\n",
        "  def target = 1\n",
        "end\n",
        "class Cli\n",
        "  def run(replay, target)\n",
        "    raise ArgumentError if replay.nil? && target.nil?\n",
        "    migration = nil\n",
        "    migration = Mig.new if replay\n",
        "    migration = Mig.new if target\n",
        "    migration.target\n",
        "  end\n",
        "end\n",
    );
    // Known issue: the guard leaves `replay` or `target` set, so one of the writes runs and
    // `migration` is a `Mig`. Tyda does not relate the two conditions.
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert_eq!(
            missing,
            [(10, "NilClass#target".to_string())],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn known_issue_returned_lists_of_different_lengths_mix_their_positions() {
    let source = concat!(
        "class Opts\n",
        "  def find(arg)\n",
        "    return { shortcut: \"x\" }, :a if arg == 1\n",
        "    return { type: :switch }, :b, true if arg == 2\n",
        "    nil\n",
        "  end\n",
        "  def parse(arg)\n",
        "    opt, id, no = find(arg)\n",
        "    opt[:shortcut] if opt\n",
        "  end\n",
        "end\n",
    );
    // Known issue: `find` returns `[Hash, Symbol]` or `[Hash, Symbol, true]`, so `opt` is a
    // Hash. Tyda joins the two lists into one `Array` of every element, so `opt` may be `true`.
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert_eq!(
            missing,
            [(9, "TrueClass#[]".to_string())],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn known_issue_reader_inherited_from_an_active_model_class_is_missing() {
    let source = concat!(
        "class DupValidator < ActiveModel::EachValidator\n",
        "  def validate_each(record, attribute, value)\n",
        "    record.errors.add(attribute, \"dup\") if options[:scope]\n",
        "  end\n",
        "end\n",
    );
    // Known issue: outside Rails mode `ActiveModel::EachValidator` has no definition, so
    // `options` may be inherited (`ActiveModel::Validator#options`). A superclass under another
    // undefined namespace is not reported. Rails mode declares the validator API.
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert_eq!(
            missing,
            [(3, "DupValidator#options".to_string())],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn date_minus_a_nullable_date_reads_the_date_overload() {
    let source = concat!(
        "require \"date\"\n",
        "class Span\n",
        "  def initialize(from, to)\n",
        "    @from = from\n",
        "    @to = to\n",
        "  end\n",
        "  def from = @from\n",
        "  def to = @to\n",
        "  def days = (to - from + 1) * 2\n",
        "end\n",
        "Span.new(Date.today, Date.today)\n",
        "Span.new(nil, Date.today)\n",
    );
    // `Date#-` with a Date gives a Rational, so `*` exists on the result.
    for compact in [false, true] {
        let found: Vec<(u32, &str, String)> = diagnostics(source, compact)
            .into_iter()
            .map(|diagnostic| (diagnostic.line, diagnostic.code, diagnostic.message))
            .collect();
        assert!(found.is_empty(), "compact={compact}: {found:?}");
    }
}

#[test]
fn argument_appended_to_a_string_local_is_checked() {
    let source = concat!(
        "class Label\n",
        "  def suffix = rand > 0.5 ? \"x\" : nil\n",
        "  def text\n",
        "    s = +\"\"\n",
        "    s << suffix.upcase\n",
        "    s << \" (#{suffix.upcase})\"\n",
        "    s\n",
        "  end\n",
        "  def list\n",
        "    items = []\n",
        "    items << suffix.upcase\n",
        "    items\n",
        "  end\n",
        "end\n",
    );
    // `String#<<` returns its receiver whatever it is given, but the argument is still an
    // expression: it is checked like the argument of the same call on an Array.
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert_eq!(
            missing,
            [
                (5, "NilClass#upcase".to_string()),
                (6, "NilClass#upcase".to_string()),
                (11, "NilClass#upcase".to_string()),
            ],
            "compact: {compact}"
        );
    }
}

#[test]
fn arguments_a_collection_result_does_not_need_are_checked() {
    let source = concat!(
        "class Label\n",
        "  def suffix = rand > 0.5 ? \"x\" : nil\n",
        "  def initialize\n",
        "    @items = []\n",
        "    @map = {}\n",
        "  end\n",
        "  def take(value) = value\n",
        "  def text\n",
        "    s = +\"\"\n",
        "    s.insert(0, suffix.upcase)\n",
        "    take(s.concat(suffix.downcase))\n",
        "    take(@items << suffix.upcase)\n",
        "    take(@map.store(suffix.upcase, 1))\n",
        "    take(@map.merge!(k: suffix.downcase))\n",
        "    h = { a: 1 }\n",
        "    h.merge!(suffix.upcase => 1)\n",
        "    list = [1, 2]\n",
        "    list.pop(1)\n",
        "    list.slice!(suffix.size)\n",
        "  end\n",
        "end\n",
    );
    for compact in [false, true] {
        let lines: Vec<u32> = missing_methods_in(source, compact)
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        assert_eq!(lines, [10, 11, 12, 13, 14, 16, 19], "compact={compact}");
    }
}

#[test]
fn block_argument_of_a_call_settled_early_is_checked() {
    let source = concat!(
        "class Label\n",
        "  def suffix = rand > 0.5 ? \"x\" : nil\n",
        "  def text\n",
        "    h = { a: 1 }\n",
        "    h.fetch(:a, &suffix.upcase.method(:center))\n",
        "    Label.new(&suffix.downcase.method(:center))\n",
        "  end\n",
        "end\n",
    );
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert_eq!(
            missing,
            [
                (5, "NilClass#upcase".to_string()),
                (6, "NilClass#downcase".to_string()),
            ],
            "compact={compact}"
        );
    }
}

#[test]
fn argument_of_a_core_function_called_on_self_in_a_module_is_checked() {
    let source = concat!(
        "module Helper\n",
        "  def suffix = rand > 0.5 ? \"x\" : nil\n",
        "  def show\n",
        "    self.puts(suffix.upcase)\n",
        "    1\n",
        "  end\n",
        "end\n",
    );
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert_eq!(
            missing,
            [(4, "NilClass#upcase".to_string())],
            "compact={compact}"
        );
    }
}

#[test]
fn value_of_a_sorbet_assertion_is_checked() {
    let source = concat!(
        "class Label\n",
        "  def suffix = rand > 0.5 ? \"x\" : nil\n",
        "  def text\n",
        "    T.let(suffix.upcase, String)\n",
        "    T.cast(suffix.downcase, String)\n",
        "    T.unsafe(suffix.upcase)\n",
        "  end\n",
        "end\n",
    );
    for compact in [false, true] {
        let lines: Vec<u32> = missing_methods_in(source, compact)
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        assert_eq!(lines, [4, 5, 6], "compact={compact}");
    }
}

#[test]
fn arguments_after_a_receiver_that_never_returns_are_not_checked() {
    let source = concat!(
        "class Label\n",
        "  def suffix = rand > 0.5 ? \"x\" : nil\n",
        "  def skip\n",
        "    nil&.insert(0, suffix.upcase)\n",
        "  end\n",
        "  def stop\n",
        "    exit.insert(0, suffix.upcase)\n",
        "  end\n",
        "end\n",
    );
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert!(missing.is_empty(), "compact={compact}: {missing:?}");
    }
}

#[test]
fn deferred_operator_call_does_not_guess_an_overload_that_needs_its_argument() {
    let source = concat!(
        "require \"date\"\n",
        "class Span\n",
        "  def initialize(from, to)\n",
        "    @from = from\n",
        "    @to = to\n",
        "  end\n",
        "  def days = (@to - @from) * 2\n",
        "end\n",
        "Span.new(Date.today, Date.today)\n",
    );
    // The first walk keeps `@to - @from` without its argument. Every `Date#-` overload takes
    // one and they return different types, so the first overload's `Date` is not the receiver.
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert!(missing.is_empty(), "compact={compact}: {missing:?}");
    }
}

#[test]
fn instance_variable_receiver_picks_the_operator_overload_by_argument() {
    let source = concat!(
        "require \"date\"\n",
        "class Calendar\n",
        "  def initialize\n",
        "    @from = Date.civil(2020, 1, 1)\n",
        "    @to = Date.civil(2020, 2, 1)\n",
        "  end\n",
        "  def days = (@to - @from).floor\n",
        "end\n",
    );
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert!(missing.is_empty(), "compact={compact}: {missing:?}");
    }
}

#[test]
fn deferred_call_keeps_the_return_that_only_a_block_overload_changes() {
    let source = concat!(
        "class Parser\n",
        "  def process(line)\n",
        "    case line\n",
        "    when /^resource/ then start(line)\n",
        "    end\n",
        "  end\n",
        "  def start(line)\n",
        "    line.match(/\"(\\w+)\"/).captures\n",
        "  end\n",
        "end\n",
    );
    // `String#match` returns `MatchData?` whatever its argument is; only the overload that
    // takes a block returns something else.
    for compact in [false, true] {
        assert_eq!(
            missing_methods_in(source, compact),
            vec![(8, "NilClass#captures".to_string())],
            "compact={compact}"
        );
    }
}

#[test]
fn indexed_instance_variable_read_waits_for_elements_written_later() {
    let source = concat!(
        "class Ticks\n",
        "  def initialize\n",
        "    @log = [0] * 11\n",
        "  end\n",
        "  def tick(clock)\n",
        "    previous = @log[0]\n",
        "    @log[0] = clock.now\n",
        "    previous + 1\n",
        "  end\n",
        "end\n",
    );
    // `@log` holds an unknown element once `tick` writes it, so the read is not `Integer?`.
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert!(missing.is_empty(), "compact={compact}: {missing:?}");
    }
}

#[test]
fn known_issue_pathname_expand_path_rejects_a_pathname_directory() {
    let source = concat!(
        "require \"pathname\"\n",
        "def rel(root) = Pathname.new(\"a\").expand_path(Pathname.new(root))\n",
        "rel(\"/\")\n",
    );
    // Known issue: Ruby accepts a Pathname here, but the bundled RBS (4.1.3) declares
    // `expand_path: (?String dir)`. RBS master uses `?path? dir`; drop this check and assert no
    // diagnostics after the RBS update.
    for compact in [false, true] {
        let mismatches: Vec<u32> = diagnostics(source, compact)
            .into_iter()
            .filter(|diagnostic| diagnostic.code == "argument_type_mismatch")
            .map(|diagnostic| diagnostic.line)
            .collect();
        assert_eq!(
            mismatches,
            [2],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn self_call_into_a_module_method_that_writes_nothing_keeps_ivar_facts() {
    let source = concat!(
        "module Helper\n",
        "  def label_of(value) = value.to_s\n",
        "end\n",
        "class Acc\n",
        "  def self.find(u) = u ? new : nil\n",
        "  def save! = true\n",
        "end\n",
        "class Svc\n",
        "  include Helper\n",
        "  def call(u) = @account = Acc.find(u)\n",
        "  def create_account\n",
        "    @account = Acc.new\n",
        "    summary\n",
        "    @account.save!\n",
        "  end\n",
        "  def summary = label_of(1)\n",
        "end\n",
    );
    for compact in [false, true] {
        let missing = missing_methods_in(source, compact);
        assert!(missing.is_empty(), "compact: {compact}: {missing:?}");
    }
}

#[test]
fn known_issue_self_call_named_describe_drops_ivar_facts() {
    let source = concat!(
        "class Acc\n",
        "  def self.find(u) = u ? new : nil\n",
        "  def save! = true\n",
        "end\n",
        "class Svc\n",
        "  def call(u) = @account = Acc.find(u)\n",
        "  def create_account\n",
        "    @account = Acc.new\n",
        "    describe\n",
        "    @account.save!\n",
        "  end\n",
        "  def describe = 1\n",
        "end\n",
    );
    // Known issue: `Svc#describe` writes no ivar, so `@account` is still the `Acc` just
    // assigned, as it is after a call with another name. `describe` seems to be read as the
    // RSpec DSL.
    for compact in [false, true] {
        assert_eq!(
            missing_methods_in(source, compact),
            [(10, "NilClass#save!".to_string())],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn guarded_attribute_reader_on_a_local_is_not_nil() {
    let source = concat!(
        "class ReaderGuard\n",
        "  def or_assign(s)\n",
        "    u = URI.parse(s)\n",
        "    u.query ||= \"\"\n",
        "    u.query.split(\"&\")\n",
        "  end\n",
        "  def raise_unless(s)\n",
        "    u = URI.parse(s)\n",
        "    raise \"x\" unless u.host\n",
        "    u.host.upcase\n",
        "  end\n",
        "  def written_after_guard(s)\n",
        "    u = URI.parse(s)\n",
        "    raise \"x\" unless u.host\n",
        "    u.host = nil\n",
        "    u.host.chomp\n",
        "  end\n",
        "  def reassigned_after_guard(s)\n",
        "    u = URI.parse(s)\n",
        "    raise \"x\" unless u.host\n",
        "    u = URI.parse(\"y\")\n",
        "    u.host.chomp\n",
        "  end\n",
        "end\n",
    );
    for compact in [false, true] {
        let actual = diagnostics(source, compact);
        let missing_lines: Vec<_> = actual
            .iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method.as_str()))
            .collect();
        assert_eq!(
            missing_lines,
            [(16, "NilClass#chomp"), (22, "NilClass#chomp")],
            "compact={compact}: {actual:?}"
        );
    }
}

fn missing_method_names(source: &str, compact: bool) -> Vec<String> {
    diagnostics(source, compact)
        .into_iter()
        .filter(|diagnostic| diagnostic.code == "missing_method")
        .map(|diagnostic| diagnostic.unresolved_method)
        .collect()
}

#[test]
fn mixin_hooks_that_send_include_add_the_module() {
    let source = concat!(
        "module Counter\n",
        "  def count = 1\n",
        "end\n",
        "module Countable\n",
        "  def self.included(base)\n",
        "    base.send :include, Counter\n",
        "  end\n",
        "end\n",
        "class Basket\n",
        "  include Countable\n",
        "end\n",
        "class Shop\n",
        "  def total = Basket.new.count\n",
        "  def missing = Basket.new.weight\n",
        "end\n",
    );
    for compact in [false, true] {
        assert_eq!(
            missing_method_names(source, compact),
            ["Basket#weight"],
            "compact={compact}"
        );
    }
}

#[test]
fn mixin_hooks_that_change_their_target_open_its_surface() {
    let source = concat!(
        "module Evaluated\n",
        "  def self.included(base)\n",
        "    base.class_eval do\n",
        "      attr_reader :size\n",
        "    end\n",
        "  end\n",
        "end\n",
        "module Passed\n",
        "  def self.included(base)\n",
        "    Registry.register(base)\n",
        "  end\n",
        "end\n",
        "module Extended\n",
        "  def self.extended(base)\n",
        "    base.send(:define_method, :label) { :x }\n",
        "  end\n",
        "end\n",
        "module Wrapper\n",
        "  def self.included(base)\n",
        "    base.include Evaluated\n",
        "  end\n",
        "end\n",
        "module Plain\n",
        "  def self.included(base)\n",
        "    base.extend ClassMethods\n",
        "    puts base.name if base.respond_to?(:name)\n",
        "  end\n",
        "  module ClassMethods\n",
        "    def build = new\n",
        "  end\n",
        "end\n",
        "module SelfExtending\n",
        "  def self.included(base)\n",
        "    base.extend self\n",
        "  end\n",
        "  def helper = 1\n",
        "end\n",
        "class Jar; include SelfExtending; end\n",
        "class Box; include Evaluated; end\n",
        "class Bag; include Passed; end\n",
        "class Tag; extend Extended; end\n",
        "class Crate; include Wrapper; end\n",
        "class Can; include Plain; end\n",
        "class Shop\n",
        "  def box = Box.new.size\n",
        "  def bag = Bag.new.size\n",
        "  def tag = Tag.new.label\n",
        "  def crate = Crate.new.size\n",
        "  def can = Can.new.size\n",
        "  def jar = Jar.new.size + Jar.helper\n",
        "end\n",
    );
    for compact in [false, true] {
        assert_eq!(
            missing_method_names(source, compact),
            ["Can#size", "Jar#size"],
            "compact={compact}"
        );
    }
}

#[test]
fn mixin_calls_on_constants_in_method_bodies_and_blocks_add_the_module() {
    let source = concat!(
        "module Greeting\n",
        "  def greet = \"hi\"\n",
        "end\n",
        "class Visitor; end\n",
        "class Guest; end\n",
        "class Host; end\n",
        "module Setup\n",
        "  def self.prepare\n",
        "    Visitor.include Greeting\n",
        "    Host.include Greeting.for_host\n",
        "  end\n",
        "end\n",
        "[1].each do\n",
        "  Guest.send(:include, Greeting)\n",
        "end\n",
        "class Shop\n",
        "  def visitor = Visitor.new.greet\n",
        "  def guest = Guest.new.greet\n",
        "  def host = Host.new.wave\n",
        "  def missing = Visitor.new.wave\n",
        "end\n",
    );
    for compact in [false, true] {
        assert_eq!(
            missing_method_names(source, compact),
            ["Visitor#wave"],
            "compact={compact}"
        );
    }
}

#[test]
fn class_macros_written_in_ruby_add_mixins_or_open_the_caller() {
    let source = concat!(
        "module Ranked\n",
        "  def rank = 1\n",
        "end\n",
        "module Macros\n",
        "  def acts_as_ranked\n",
        "    send :include, Ranked\n",
        "  end\n",
        "  def acts_as_open\n",
        "    configure_open\n",
        "  end\n",
        "  def configure_open\n",
        "    class_eval do\n",
        "      attr_reader :opened\n",
        "    end\n",
        "  end\n",
        "end\n",
        "class Player\n",
        "  extend Macros\n",
        "  acts_as_ranked\n",
        "end\n",
        "class Door\n",
        "  extend Macros\n",
        "  acts_as_open\n",
        "end\n",
        "class Store\n",
        "  def self.setting(name) = (@settings ||= []) << name\n",
        "  setting :a\n",
        "end\n",
        "module Tracked\n",
        "  def track = 1\n",
        "end\n",
        "class Cart\n",
        "  def self.tracks(on: false)\n",
        "    return unless on\n",
        "    include Tracked\n",
        "  end\n",
        "  tracks on: true\n",
        "end\n",
        "class Shop\n",
        "  def player = Player.new.rank\n",
        "  def door = Door.new.opened\n",
        "  def missing = Player.new.score\n",
        "  def store = Store.new.value\n",
        "  def cart = Cart.new.track\n",
        "end\n",
    );
    for compact in [false, true] {
        assert_eq!(
            missing_method_names(source, compact),
            ["Player#score", "Store#value"],
            "compact={compact}"
        );
    }
}

#[test]
fn nil_guarded_self_readers_match_with_and_without_explicit_self() {
    let source = concat!(
        "class Span\n",
        "  attr_accessor :start, :finish\n",
        "  def initialize(start, finish)\n",
        "    @start = start\n",
        "    @finish = finish\n",
        "  end\n",
        "  def ratio = rand(10) > 5 ? 3 : nil\n",
        "  def nested_operand\n",
        "    return 0 if start.nil? || finish.nil?\n",
        "    x = start + ((finish - start + 1) * 2 / 100)\n",
        "    x\n",
        "  end\n",
        "  def nested_operand_after_plain_method_guard\n",
        "    return 0 if ratio.nil?\n",
        "    x = ratio + (start.to_i * 1)\n",
        "    x\n",
        "  end\n",
        "  def parenthesized_conjunction\n",
        "    (start && finish) ? finish - start : 0\n",
        "  end\n",
        "  def explicit_self_reader\n",
        "    if self.start && self.start.positive?\n",
        "      self.start + 1\n",
        "    end\n",
        "  end\n",
        "  def explicit_self_guard_bare_use\n",
        "    return 0 if self.finish.nil?\n",
        "    finish + 1\n",
        "  end\n",
        "  def unguarded\n",
        "    finish - start\n",
        "  end\n",
        "  def written_after_guard\n",
        "    return 0 if self.start.nil?\n",
        "    self.start = nil\n",
        "    self.start + 1\n",
        "  end\n",
        "end\n",
        "Span.new(1, 2)\n",
        "Span.new(nil, nil)\n",
    );
    for compact in [false, true] {
        let missing: Vec<_> = diagnostics(source, compact)
            .into_iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| (diagnostic.line, diagnostic.unresolved_method))
            .collect();
        assert_eq!(
            missing,
            [
                (31, "NilClass#-".to_string()),
                (36, "NilClass#+".to_string())
            ],
            "compact={compact}"
        );
    }
}

#[test]
fn call_on_self_class_in_a_module_checks_its_arguments_and_not_the_module() {
    let source = r#"
module Queued
  def requeue
    job = nil
    self.class.perform_in(job.id)
  end
end
"#;
    for compact in [false, true] {
        let messages: Vec<String> = diagnostics(source, compact)
            .into_iter()
            .filter(|diagnostic| diagnostic.code == "missing_method")
            .map(|diagnostic| diagnostic.message)
            .collect();
        assert_eq!(
            messages,
            ["Method `id` not found for `NilClass`"],
            "compact: {compact}"
        );
    }
}

fn codes_in(source: &str, compact: bool) -> Vec<(u32, &'static str)> {
    diagnostics(source, compact)
        .into_iter()
        .map(|diagnostic| (diagnostic.line, diagnostic.code))
        .collect()
}

fn sorbet_codes_in(source: &str, compact: bool) -> Vec<(u32, &'static str)> {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    std::fs::create_dir_all(dir.path().join("sorbet")).expect("failed to create sorbet dir");
    std::fs::write(dir.path().join("sorbet/config"), ".\n").expect("failed to write sorbet/config");
    diagnostics_in_project(source, None, Some(dir.path().to_path_buf()), compact)
        .into_iter()
        .map(|diagnostic| (diagnostic.line, diagnostic.code))
        .collect()
}

#[test]
fn known_issue_push_to_a_declared_array_is_not_checked() {
    let source = concat!(
        "list = [] #: Array[Integer]\n",
        "list << \"s\"\n",
        "class Foo\n",
        "  # @rbs @list: Array[Integer]\n",
        "  def initialize = @list = []\n",
        "  def add = @list << \"s\"\n",
        "end\n",
        "#: (Array[Integer]) -> void\n",
        "def fill(xs)\n",
        "  xs << \"s\"\n",
        "end\n",
    );
    // Known issue: `Array[Integer]#<<` takes an `Integer`, so each push of a String should be an
    // `argument_type_mismatch` (lines 2, 6 and 10). Tyda does not check arguments against the
    // receiver's type arguments.
    for compact in [false, true] {
        assert_eq!(
            codes_in(source, compact),
            [],
            "known issue fixed (compact: {compact}); drop this check and expect the three reports"
        );
    }
}

#[test]
fn known_issue_type_assertion_with_an_unrelated_value_is_not_reported() {
    let source = concat!("x = \"s\" #: Integer\n", "y = T.let(\"s\", Integer)\n",);
    // Known issue: a String can never be an Integer, so both declarations should be reported as
    // a mismatch. Tyda trusts the declared type and reports nothing.
    for compact in [false, true] {
        assert_eq!(
            codes_in(source, compact),
            [],
            "known issue fixed (compact: {compact}); drop this check and expect reports on lines 1 and 2"
        );
    }
}

#[test]
fn known_issue_write_to_a_declared_variable_is_not_checked() {
    let source = concat!(
        "class B\n",
        "  # @rbs @w: Integer\n",
        "  def set_w = @w = \"s\"\n",
        "end\n",
    );
    // Known issue: the write puts a String into an ivar declared as Integer, so line 3 should be
    // reported. Tyda does not check writes against the declared type.
    for compact in [false, true] {
        assert_eq!(
            codes_in(source, compact),
            [],
            "known issue fixed (compact: {compact}); drop this check and expect the report"
        );
    }
}

#[test]
fn known_issue_write_to_a_sorbet_declared_variable_is_not_checked() {
    let source = concat!(
        "class A\n",
        "  def initialize\n",
        "    @x = 1 #: Integer\n",
        "    @y = T.let(1, Integer)\n",
        "  end\n",
        "  def set_x = @x = \"s\"\n",
        "  def set_y = @y = \"s\"\n",
        "  def local\n",
        "    z = 1 #: Integer\n",
        "    z = \"s\"\n",
        "    z\n",
        "  end\n",
        "end\n",
    );
    // Known issue: in a Sorbet project `#:` on an assignment and `T.let` declare the variable, so
    // each write of a String should be reported (lines 6, 7 and 10). Tyda does not check writes
    // against the declared type.
    for compact in [false, true] {
        assert_eq!(
            sorbet_codes_in(source, compact),
            [],
            "known issue fixed (compact: {compact}); drop this check and expect the three reports"
        );
    }
}

#[test]
fn known_issue_setter_call_arguments_are_not_checked() {
    let source = concat!(
        "class Person\n",
        "  attr_writer :age #: Integer\n",
        "  #: (Integer) -> Integer\n",
        "  def score=(v) = v\n",
        "end\n",
        "Person.new.age = \"s\"\n",
        "Person.new.score = \"s\"\n",
    );
    // Known issue: both setters take an Integer, so lines 6 and 7 should be
    // `argument_type_mismatch`. The same call written as `set_score("s")` is reported; the
    // `x.name = value` form is not checked.
    for compact in [false, true] {
        assert_eq!(
            codes_in(source, compact),
            [],
            "known issue fixed (compact: {compact}); drop this check and expect two argument_type_mismatch"
        );
    }
}

#[test]
fn known_issue_new_arguments_are_not_checked_against_initialize() {
    let source = concat!(
        "class Point\n",
        "  #: (name: String) -> void\n",
        "  def initialize(name:) = @name = name\n",
        "end\n",
        "Point.new(name: 1)\n",
        "class User < T::Struct\n",
        "  const :name, String\n",
        "end\n",
        "User.new(name: 1)\n",
    );
    // Known issue: `initialize` declares `name` as a String, so lines 5 and 9 should be
    // `argument_type_mismatch`. `new` is compared with `initialize` only for a class with a
    // bounded type parameter.
    for compact in [false, true] {
        assert_eq!(
            codes_in(source, compact),
            [],
            "known issue fixed (compact: {compact}); drop this check and expect two argument_type_mismatch"
        );
    }
}

#[test]
fn known_issue_inline_type_assertion_applies_to_the_innermost_expression() {
    let source = concat!(
        "class Let\n",
        "end\n",
        "l = Let.new #: Let?\n",
        "x = ARGV.first #: String\n",
        "#: (String) -> Integer\n",
        "def len(s)\n",
        "  t = s.length #: Integer\n",
        "  t\n",
        "end\n",
        "#: (Integer) -> Integer\n",
        "def num(v) = v\n",
        "#: (untyped) -> void\n",
        "def cast(y)\n",
        "  r = num y #: as Symbol\n",
        "end\n",
        "m = <<~MSG.strip.strip #: String?\n",
        "  hi\n",
        "MSG\n",
    );
    // Known issue: the trailing `#:` types the whole expression (`ARGV.first`, `num y`), but
    // diagnostics apply it to the innermost receiver or argument (`ARGV`, `y`). The inferred
    // RBS is right; drop this check and assert no diagnostics.
    for compact in [false, true] {
        let mut found = codes_in(source, compact);
        found.sort();
        assert_eq!(
            found,
            [
                (3, "missing_method"),
                (3, "missing_method"),
                (4, "missing_method"),
                (7, "missing_method"),
                (14, "argument_type_mismatch"),
                (16, "missing_method"),
                (16, "missing_method"),
            ],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn known_issue_required_block_parameter_is_nilable() {
    let source = concat!(
        "#: { (Integer) -> String } -> void\n",
        "def run(&blk) = blk.call(1)\n",
    );
    // Known issue: the signature requires a block, so `blk` is never nil and `call` exists.
    for compact in [false, true] {
        assert_eq!(
            missing_methods_in(source, compact),
            [(2, "NilClass#call".to_string())],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn known_issue_or_assign_with_a_nilable_declared_value_is_nilable() {
    let source = concat!(
        "class A\n",
        "  #: -> Integer\n",
        "  def foo\n",
        "    @x ||= 42 #: Integer?\n",
        "  end\n",
        "end\n",
        "class B\n",
        "  extend T::Sig\n",
        "  sig { returns(T::Array[Integer]) }\n",
        "  def items\n",
        "    @items ||= T.let([], T.nilable(T::Array[Integer]))\n",
        "  end\n",
        "end\n",
    );
    // Known issue: `@x ||= value` returns `@x` when it is truthy and the new value otherwise,
    // and the new value is not nil, so the result is not nil. The nilable type declares the
    // ivar for memoization (Sorbet reveals `Integer`). Tyda returns the declared nilable type.
    for compact in [false, true] {
        assert_eq!(
            sorbet_codes_in(source, compact),
            [(4, "return_type_mismatch"), (11, "return_type_mismatch")],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn known_issue_any_value_is_not_an_object_for_a_sig_return() {
    let source = concat!(
        "class K\n",
        "  extend T::Sig\n",
        "  sig { returns(Object) }\n",
        "  def k = 1\n",
        "  sig { returns(BasicObject) }\n",
        "  def b = 1\n",
        "end\n",
    );
    // Known issue: `1` is an Integer, and Integer is an Object and a BasicObject.
    for compact in [false, true] {
        assert_eq!(
            codes_in(source, compact),
            [(4, "return_type_mismatch"), (6, "return_type_mismatch")],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn known_issue_sorbet_runtime_constants_are_reported_as_undefined() {
    let source = concat!(
        "class K\n",
        "  extend T::Sig\n",
        "  Num = T.type_alias { T.any(Integer, Float) }\n",
        "  sig { params(x: Num).returns(Num) }\n",
        "  def f(x) = x\n",
        "  def g = T.reveal_type(1)\n",
        "end\n",
        "class P < T::Struct\n",
        "  prop :a, T::Array[Integer]\n",
        "  const :h, T::Hash[Symbol, Integer]\n",
        "  prop :s, T::Set[Integer]\n",
        "end\n",
        "class W\n",
        "  T::Sig::WithoutRuntime.sig { returns(Integer) }\n",
        "  def w = 1\n",
        "end\n",
    );
    // Known issue: `T`, `T::Array`, `T::Hash`, `T::Set` and `T::Sig::WithoutRuntime` are
    // defined by sorbet-runtime, and `returns` is the sig builder inside the block.
    for compact in [false, true] {
        let mut found = codes_in(source, compact);
        found.sort();
        assert_eq!(
            found,
            [
                (3, "unresolved_constant"),
                (3, "unresolved_constant"),
                (6, "unresolved_constant"),
                (9, "unresolved_constant"),
                (10, "unresolved_constant"),
                (11, "unresolved_constant"),
                (14, "missing_method"),
                (14, "unresolved_constant"),
            ],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn known_issue_sorbet_generic_class_index_is_missing() {
    let source = concat!(
        "class Box\n",
        "  extend T::Sig\n",
        "  extend T::Generic\n",
        "  Elem = type_member\n",
        "  sig { params(v: Elem).void }\n",
        "  def initialize(v) = @v = v\n",
        "end\n",
        "class Use\n",
        "  def a = Box[Integer].new(1)\n",
        "end\n",
    );
    // Known issue: `T::Generic` gives the class `[]`, which returns the class itself.
    for compact in [false, true] {
        assert_eq!(
            missing_methods_in(source, compact),
            [(9, "Box#[]".to_string())],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}

#[test]
fn known_issue_sorbet_bind_does_not_change_self() {
    let source = concat!(
        "class A\n",
        "  extend T::Sig\n",
        "  sig { returns(Integer) }\n",
        "  def size = 1\n",
        "end\n",
        "class Use\n",
        "  def blk_ret\n",
        "    [1].map do\n",
        "      T.bind(self, A)\n",
        "      size\n",
        "    end\n",
        "  end\n",
        "  def lam = -> { T.bind(self, A); size }\n",
        "end\n",
    );
    // Known issue: after `T.bind(self, A)` the block body runs with `self` as an `A`, which has
    // `size`.
    for compact in [false, true] {
        assert_eq!(
            missing_methods_in(source, compact),
            [(10, "Use#size".to_string()), (13, "Use#size".to_string())],
            "known issue fixed (compact: {compact}); drop this check and assert no diagnostics"
        );
    }
}
