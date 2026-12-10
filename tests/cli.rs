use std::fs;
use std::process::Command;

fn tyda_bin() -> Command {
    let bin = env!("CARGO_BIN_EXE_tyda");
    Command::new(bin)
}

const RB1: &str = "class A\n  def foo\n    'hello'\n  end\nend\n";
const RB2: &str = "class A\n  def foo\n    42\n  end\nend\n";
const RB3: &str = "class B\n  def foo\n    'x'\n  end\nend\n";
const RB4: &str = "class A\n  def foo(x, y)\n    x + y\n  end\nend\n";
const AASM_RB: &str =
    "class A\n  aasm do\n    state :draft, initial: true\n    event :pay do\n    end\n  end\nend\n";
const RB5: &str = "class A\n  def foo(x)\n    x.unknown_call\n  end\nend\n";

/// The published ruby/vscode-typeprof extension validates the server by matching
/// the *whole* `--version` output against `/^typeprof (\d+.\d+.\d+)$/`, version
/// >= 0.30.1. Assert the output is exactly such a line.
fn assert_typeprof_compatible(stdout: &str) {
    let line = stdout.trim();
    let rest = line
        .strip_prefix("typeprof ")
        .unwrap_or_else(|| panic!("output must be `typeprof X.Y.Z`, got: {stdout:?}"));
    let parts: Vec<u32> = rest.split('.').filter_map(|p| p.parse().ok()).collect();
    assert_eq!(parts.len(), 3, "expected `typeprof X.Y.Z`, got: {stdout:?}");
    assert!(
        parts >= vec![0, 30, 1],
        "typeprof version must be >= 0.30.1, got: {stdout:?}"
    );
}

#[test]
fn version_long_flag() {
    let output = tyda_bin().arg("--version").output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_typeprof_compatible(&stdout);
}

#[test]
fn version_short_flag() {
    let output = tyda_bin().arg("-v").output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_typeprof_compatible(&stdout);
}

#[test]
fn lsp_version_is_typeprof_compatible() {
    let output = tyda_bin()
        .arg("lsp")
        .arg("--version")
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_typeprof_compatible(&stdout);
}

#[test]
fn no_args_exits_with_error() {
    let output = tyda_bin().output().expect("failed to run");
    assert!(!output.status.success(), "should exit with error code");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Usage"),
        "expected usage message, got: {stderr}"
    );
}

#[test]
fn batch_resolution_keeps_untyped_right_side_of_short_circuit() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("list.rb");
    fs::write(
        &file,
        "class Node\n  def initialize(tail)\n    @tail = tail\n  end\n  attr_reader :tail\n  \
         def empty? = false\n  def same_end(other)\n    current = self\n    \
         current = current.tail if other\n    current.empty? && other.empty?\n  end\nend\n\
         class Empty < Node\n  def initialize; end\n  def empty? = true\nend\n\
         Node.new(Empty.new)\n",
    )
    .unwrap();
    let output = tyda_bin().arg(&file).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("def same_end: (untyped other) -> untyped\n"),
        "got: {stdout}"
    );
}

/// After `x << v if reader&.check`, the branches join the guard's non-nil fact with the
/// reader itself, which is just the reader.
#[test]
fn safe_navigation_after_a_guard_on_a_mixin_reader_keeps_the_call_type() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tagging.rb");
    fs::write(
        &file,
        "module Tagging\n  def blue?\n    :red if track&.include?(\"Red\")\n    \
         track&.include?(\"Blue\")\n  end\nend\n\
         class Talk\n  include Tagging\n\n  def track = source.to_s\n  \
         def source = Talk.new\nend\n",
    )
    .unwrap();
    let output = tyda_bin().arg(&file).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("def blue?: -> bool\n"), "got: {stdout}");
}

#[test]
fn returned_argument_stays_untyped_for_a_caller_passing_an_unknown_value() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("naming.rb"),
        "module Naming\n  def file_name(name)\n    name\n  end\nend\n",
    )
    .unwrap();
    let caller = |class_name: &str, argument: &str| {
        format!(
            "class {class_name}\n  include Naming\n\n  def show\n    @upload = find_upload\n    \
             deliver(filename: file_name({argument}))\n  end\n\n  \
             def deliver(options = {{}})\n    nil\n  end\nend\n"
        )
    };
    fs::write(dir.path().join("pages.rb"), caller("Pages", "\"page.pdf\"")).unwrap();
    fs::write(
        dir.path().join("uploads.rb"),
        caller("Uploads", "@upload.filename"),
    )
    .unwrap();
    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let deliver = |class_name: &str| {
        stdout
            .split(&format!("class {class_name}\n"))
            .nth(1)
            .and_then(|body| body.lines().find(|line| line.contains("def deliver")))
            .unwrap_or_else(|| panic!("no {class_name}#deliver in: {stdout}"))
            .trim()
            .to_string()
    };
    assert_eq!(
        deliver("Pages"),
        "def deliver: (?(Hash[untyped, untyped] | { filename: String }) options) -> nil"
    );
    assert_eq!(
        deliver("Uploads"),
        "def deliver: (?(Hash[untyped, untyped] | { filename: untyped }) options) -> nil"
    );
}

#[test]
fn analyze_single_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("a.rb");
    fs::write(&rb_file, RB1).expect("failed to write");

    let output = tyda_bin()
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("class A"),
        "expected RBS output, got: {stdout}"
    );
    assert!(
        stdout.contains("def foo"),
        "expected method sig, got: {stdout}"
    );
}

#[test]
fn analyze_single_file_uses_rbs_collection_config() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let collection_dir = dir.path().join("vendor").join("rbs_collection");
    fs::create_dir_all(&collection_dir).expect("failed to create collection");
    fs::write(
        dir.path().join("rbs_collection.yaml"),
        "path: vendor/rbs_collection\ngems: []\n",
    )
    .expect("failed to write collection config");
    fs::write(
        collection_dir.join("external_source.rbs"),
        "class ExternalSource\n  def label: () -> String\nend\n",
    )
    .expect("failed to write rbs");
    let rb_file = dir.path().join("a.rb");
    fs::write(
        &rb_file,
        "class App\n  def collection_label(source)\n    source.label\n  end\nend\n\nApp.new.collection_label(ExternalSource.new)\n",
    )
    .expect("failed to write ruby");

    let output = tyda_bin()
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("def collection_label: (ExternalSource source) -> String"),
        "expected RBS collection method type, got: {stdout}"
    );
}

#[test]
fn active_record_relation_types_win_over_untyped_rbs_returns() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let root = dir.path();
    let write = |path: &str, content: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).expect("failed to create dir");
        fs::write(path, content).expect("failed to write file");
    };
    write(
        "Gemfile.lock",
        "GEM\n  remote: https://rubygems.org/\n  specs:\n    activerecord (8.1.2)\n    rails (8.1.2)\n\nDEPENDENCIES\n  rails\n",
    );
    write(
        "db/schema.rb",
        "ActiveRecord::Schema.define(version: 1) do\n  create_table \"posts\" do |t|\n    t.string \"title\"\n  end\nend\n",
    );
    write(
        "app/models/application_record.rb",
        "class ApplicationRecord < ActiveRecord::Base\n  self.abstract_class = true\nend\n",
    );
    write(
        "app/models/post.rb",
        "class Post < ApplicationRecord\n  scope :recent, -> { where(id: 1) }\n  def self.purge(ids) = where(id: ids).delete_all\nend\n",
    );
    write(
        "app/services/cleaner.rb",
        "class Cleaner\n  def purge = Post.where(id: 1).delete_all\n  def present? = Post.all.exists?\nend\n",
    );
    // Generated gem RBS often declares these returns as `untyped | X`.
    write(
        "rbs_collection.yaml",
        "path: vendor/rbs_collection\ngems: []\n",
    );
    write(
        "vendor/rbs_collection/activerecord/relation.rbs",
        "module ActiveRecord\n  class Relation\n    def delete_all: () -> (untyped | 0)\n    def exists?: (*untyped) -> (false | untyped)\n  end\nend\n",
    );

    let output = tyda_bin().arg(root).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for expected in [
        "def self.purge: (untyped ids) -> Integer",
        "def purge: -> Integer",
        "def present?: -> bool",
    ] {
        assert!(
            stdout.contains(expected),
            "expected `{expected}`, got: {stdout}"
        );
    }
}

#[test]
fn include_synthetic_methods_renders_active_record_find_overloads() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let models_dir = dir.path().join("app").join("models");
    fs::create_dir_all(&models_dir).expect("failed to create models dir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("failed to write Gemfile");
    fs::write(
        models_dir.join("post.rb"),
        "class Post < ApplicationRecord\nend\n",
    )
    .expect("failed to write model");

    let output = tyda_bin()
        .arg("--include-synthetic-dsl-methods")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("def self.find: ((Integer | String) id_or_ids) -> Post"),
        "missing scalar ActiveRecord.find signature: {stdout}"
    );
    assert!(
        stdout.contains("| (Array[Integer | String] id_or_ids) -> Array[Post]"),
        "missing array ActiveRecord.find overload: {stdout}"
    );
    let variadic_signature =
        "| ((Integer | String) id_or_ids, *(Integer | String) ids) -> Array[Post]";
    assert!(
        stdout.contains(variadic_signature),
        "missing variadic ActiveRecord.find overload: {stdout}"
    );
}

#[test]
fn batch_methods_with_a_block_return_nil_across_files() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let root = dir.path();
    let write = |path: &str, content: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).expect("failed to create dir");
        fs::write(path, content).expect("failed to write file");
    };
    write(
        "Gemfile.lock",
        "GEM\n  remote: https://rubygems.org/\n  specs:\n    activerecord (8.0.4)\n    rails (8.0.4)\n\nDEPENDENCIES\n  rails\n",
    );
    // The caller sorts before the models, so the model class is known only after the merge.
    write(
        "app/lib/a_feeds.rb",
        "class AFeeds\n  def each_list = List.where(x: 1).find_each { |list| list }\n  \
         def each_model = List.find_each { |list| list }\n  \
         def batches = List.in_batches { |batch| batch }\n  \
         def enumerator = List.where(x: 1).find_each\nend\n",
    );
    write(
        "app/models/application_record.rb",
        "class ApplicationRecord < ActiveRecord::Base\n  self.abstract_class = true\nend\n",
    );
    write(
        "app/models/list.rb",
        "class List < ApplicationRecord\nend\n",
    );

    let output = tyda_bin().arg(root).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for expected in [
        "def each_list: -> nil",
        "def each_model: -> nil",
        "def batches: -> nil",
        "def enumerator: -> Enumerator[List]",
    ] {
        assert!(
            stdout.contains(expected),
            "expected `{expected}`, got: {stdout}"
        );
    }
}

#[test]
fn analyze_renders_struct_in_default_compact_scan() {
    // Regression: the default (non-verbose) CLI renders the workspace registry
    // built by the compact scan, whose `retain_file_facts` keeps a class only
    // when its members carry a matching `file_path`. `Struct.new`/`Data.define`
    // generated members must therefore be associated with the file, or the
    // whole type silently disappears from `tyda file.rb` output.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("shapes.rb");
    fs::write(
        &rb_file,
        "Point = Struct.new(:x, :y) do\n  def dist = x + y\nend\nMeasure = Data.define(:amount, :unit)\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("class Point"),
        "missing Struct class: {stdout}"
    );
    assert!(
        stdout.contains("def dist"),
        "missing Struct block method: {stdout}"
    );
    assert!(
        stdout.contains("def self.members"),
        "missing Struct members: {stdout}"
    );
    assert!(
        stdout.contains("class Measure"),
        "missing Data class: {stdout}"
    );
}

#[test]
fn deferred_receivers_resolve_across_files_through_declarations() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a.rb"),
        r#"class Holder
  attr_reader :label, :sum, :unknown
  def initialize(n, other)
    @label = n.to_s
    @sum = n + 1.5
    @unknown = other.to_s
  end
  def self.build(a, b) = new(b, a)
end
"#,
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("b.rb"),
        r#"class Client
  def direct(q) = Holder.new(1, q).label
  def forwarded(q) = Holder.build(q, 1).label
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for expected in [
        "def label: -> String",
        // `+` keeps no argument here and its overloads disagree.
        "def sum: -> untyped",
        "def unknown: -> untyped",
        "def direct: (untyped q) -> String",
        "def forwarded: (untyped q) -> String",
    ] {
        assert!(stdout.contains(expected), "missing {expected}: {stdout}");
    }
}

#[test]
fn calls_on_another_files_return_take_their_arguments() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("counter.rb"),
        r#"class Counter
  def self.count = 4
  def self.items = [1, 2]
end
"#,
    )
    .expect("failed to write");
    // No file names `Integer` or `Array` as a receiver, so their declarations are not
    // loaded when the calls below are looked at again with the merged files.
    fs::write(
        dir.path().join("pool.rb"),
        r#"class Pool
  def total = Counter.count + 4
  def first_two = Counter.items.first(2)
  def mapped = Counter.items.map { |i| i.to_s }
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for expected in [
        "def total: -> Integer",
        "def first_two: -> [1, 2]",
        "def mapped: -> Array[String]",
    ] {
        assert!(stdout.contains(expected), "missing {expected}: {stdout}");
    }
}

#[test]
fn replayed_worker_perform_keeps_the_type_of_a_call_on_another_files_return() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("service.rb"),
        r#"class Service
  def initialize(hook); @hook = hook; end
  def execute = Response.new
end

class Response
  def status = 200
end
"#,
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("hook_worker.rb"),
        r#"class HookWorker
  def perform(hook)
    return unless hook

    Service.new(hook).execute.tap do |response|
      response.status
    end
  end
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // No caller passes arguments, and the `perform` void convention must not stand in for
    // the replayed body's result.
    assert!(
        stdout.contains("def perform: (untyped hook) -> Response?"),
        "unexpected perform return: {stdout}"
    );
}

#[test]
fn known_issue_call_with_arguments_on_an_ivar_from_another_files_return_is_untyped() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("counter.rb"),
        "class Counter\n  def self.count = 4\nend\n",
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("pool.rb"),
        r#"class Pool
  def stored
    @count = Counter.count
    @count + 4
  end
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: the call on the instance variable is not typed again with its argument
    // once the other file gives `@count` its type.
    assert!(
        stdout.contains("  def stored: -> untyped\n"),
        "known issue fixed; drop this check and expect Integer: {stdout}"
    );
}

#[test]
fn known_issue_method_of_a_class_from_another_file_reads_an_enumerable_overload() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("best_set.rb"),
        "class BestSet\n  def find_all(req) = [req]\nend\n",
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("installer.rb"),
        r#"class Installer
  def initialize
    @remote_set = BestSet.new
  end

  def found = @remote_set.find_all(1)
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: `BestSet#find_all` is defined in the other file, but the call reads
    // `Enumerable#find_all` before the files are merged. The scenario path returns `[1]`.
    assert!(
        stdout.contains("  def found: -> Enumerator[untyped, Array[untyped]]\n"),
        "known issue fixed; drop this check and expect [1]: {stdout}"
    );
}

#[test]
fn append_to_an_array_ivar_from_another_file_reaches_the_reader() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("defaults.rb"),
        "module Hooks\n  @done ||= []\n  @text = +\"\"\nend\n",
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("hooks.rb"),
        r#"module Hooks
  def self.add_done(&hook)
    @done << hook
    @text << "x"
    nil
  end

  class << self
    attr_reader :done, :text
  end
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def self.done: -> Array[Proc]\n"),
        "unexpected reader: {stdout}"
    );
    assert!(
        !stdout.contains("def self.text: -> Array"),
        "a String ivar must not become an array: {stdout}"
    );
}

#[test]
fn block_call_on_an_array_of_procs_from_another_file_returns_the_array() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("hooks.rb"),
        r#"module Hooks
  @hooks ||= []

  def self.add(&hook)
    @hooks << hook
  end

  class << self
    attr_reader :hooks
  end
end
"#,
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("runner.rb"),
        r#"class Runner
  def run
    Hooks.hooks.each { |hook| hook.call(self) }
  end

  def run_unless_empty
    Hooks.hooks.each { |hook| hook.call(self) } unless Hooks.hooks.empty?
  end
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def run: -> Array[Proc]\n"),
        "unexpected run: {stdout}"
    );
    assert!(
        stdout.contains("  def run_unless_empty: -> Array[Proc]?\n"),
        "unexpected run_unless_empty: {stdout}"
    );
}

#[test]
fn known_issue_append_to_an_initialize_array_ivar_from_another_file_is_lost() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("box.rb"),
        "class Box\n  def initialize\n    @items = []\n  end\n\n  attr_reader :items\nend\n",
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("box_add.rb"),
        "class Box\n  def add\n    @items << 1\n    nil\n  end\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: the file with `<<` does not know `@items`, so the CLI keeps the empty tuple
    // from `initialize`. The scenario runner, which reads the other file first, gives `[1]`.
    assert!(
        stdout.contains("  def items: -> [ ]\n"),
        "known issue fixed; drop this check and expect what the scenario runner gives: {stdout}"
    );
}

#[test]
fn known_issue_push_to_an_annotated_array_ivar_drops_its_element_type() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("foo.rb"),
        r#"class Foo
  def initialize
    @list = [] #: Array[Integer]
  end

  def add(thing) = @list << thing
  def get = @list
end

Foo.new.add("s")
"#,
    )
    .expect("failed to write");
    let sorbet = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(sorbet.path().join("sorbet")).expect("failed to create sorbet dir");
    fs::write(sorbet.path().join("sorbet").join("config"), "--dir=.\n").expect("write config");
    fs::write(
        sorbet.path().join("bag.rb"),
        r#"class Bag
  def initialize
    @list = T.let([], T::Array[Integer])
  end

  def add(thing) = @list << thing
  def get = @list
end

Bag.new.add("s")
"#,
    )
    .expect("failed to write");

    for (dir, class_name) in [(&dir, "Foo"), (&sorbet, "Bag")] {
        let output = tyda_bin()
            .arg(dir.path().to_str().unwrap())
            .output()
            .expect("failed to run");
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        // Known issue: the declared `Array[Integer]` should stay as it is after `<<`. The CLI
        // drops the element type to `untyped`; the scenario runner widens it to
        // `Array[Integer | String]` (`known-issues/declared_type_widening.md`).
        assert!(
            stdout.contains("  def add: (String thing) -> Array[untyped]\n")
                && stdout.contains("  def get: -> Array[untyped]\n"),
            "known issue fixed ({class_name}); drop this check and expect Array[Integer]: {stdout}"
        );
    }
}

#[test]
fn known_issue_generic_method_called_from_another_file_returns_the_type_parameter() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("box.rb"),
        r#"# @rbs generic E
class Box
  #: (E) -> void
  def initialize(v)
    @v = v
  end

  #: -> E
  def get = @v
end
"#,
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("use.rb"),
        "class Use\n  def a = Box.new(1).get\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: `Box.new(1)` is a `Box[Integer]`, so `get` returns `Integer`. When `Box` is
    // in another file the CLI leaves the class type parameter `E`, which is not defined in
    // `Use`. The scenario runner and a single file give `Integer`.
    assert!(
        stdout.contains("  def a: -> E\n"),
        "known issue fixed; drop this check and expect Integer: {stdout}"
    );
}

#[test]
fn known_issue_generic_method_on_a_parameter_returns_the_type_parameter() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(dir.path().join("sorbet")).expect("failed to create sorbet dir");
    fs::write(dir.path().join("sorbet").join("config"), "--dir=.\n").expect("write config");
    fs::write(
        dir.path().join("box.rb"),
        r#"class Box
  extend T::Generic
  Elem = type_member

  sig { params(v: Elem).void }
  def initialize(v)
    @v = v
  end

  sig { returns(Elem) }
  def get = @v
end

class Use
  def a(b) = b.get
end

Use.new.a(Box.new(1))
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: `b` is a `Box[Integer]` from the caller, so `b.get` returns `Integer`. The
    // CLI leaves the class type parameter `Elem`, which is not defined in `Use`. The scenario
    // runner gives `Integer`. `#: [E]` with `#: -> E` behaves the same.
    assert!(
        stdout.contains("  def a: (Box[Integer] b) -> Elem\n"),
        "known issue fixed; drop this check and expect Integer: {stdout}"
    );
}

#[test]
fn known_issue_rbi_sig_does_not_type_a_source_method() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rbi_dir = dir.path().join("sorbet").join("rbi");
    fs::create_dir_all(&rbi_dir).expect("failed to create rbi dir");
    fs::write(dir.path().join("sorbet").join("config"), "--dir=.\n").expect("write config");
    fs::write(
        rbi_dir.join("a.rbi"),
        r#"class A
  sig { returns(Integer) }
  def count; end

  class << self
    sig { returns(Integer) }
    def make; end
  end
end
"#,
    )
    .expect("failed to write rbi");
    fs::write(
        dir.path().join("a.rb"),
        "class A\n  def initialize = @count = 0\n  attr_reader :count\n  def self.make = new\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: the RBI `sig` declares both methods as `Integer`. Callers read it, but the CLI
    // prints the source inference for the methods themselves. The scenario runner gives
    // `Integer` for both.
    assert!(
        stdout.contains("  def count: -> 0\n") && stdout.contains("  def self.make: -> A\n"),
        "known issue fixed; drop this check and expect Integer: {stdout}"
    );
}

#[test]
fn reopened_core_class_header_ignores_a_stdlib_declaration_extending_it() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("diff.rb"),
        "module Diffable\n  def diff(other) = 1\nend\n\nclass Array\n  include Diffable\nend\n",
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("importer.rb"),
        "class Importer\n  def rows(path) = CSV.read(path)\n  def lines = Exporter.new.run\nend\n",
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("exporter.rb"),
        "class Exporter\n  def run = CSV.parse(\"a,b\")\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Core RBS declares no superclass for Array; csv.rbs adds one only when `CSV` loads.
    assert!(
        stdout.contains("class Array[unchecked out E]\n  include Diffable"),
        "unexpected Array header: {stdout}"
    );
}

#[test]
fn analyze_directory() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("a.rb"), RB2).expect("failed to write");
    fs::write(dir.path().join("b.rb"), RB3).expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("class A"), "missing A: {stdout}");
    assert!(stdout.contains("class B"), "missing B: {stdout}");
}

// The CLI merges per-file results, which must carry the facts these declarations come from.
#[test]
fn analyze_directory_keeps_type_params_and_embedded_rbs() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a.rb"),
        concat!(
            "class Holder\n",
            "  # @rbs!\n",
            "  #   interface _Named\n",
            "  #     def name: () -> String\n",
            "  #   end\n",
            "\n",
            "  def keep(x) = x\n",
            "end\n",
        ),
    )
    .expect("failed to write");
    fs::write(dir.path().join("b.rb"), "Holder.new.keep(1)\n").expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def keep: [X] (X x) -> X"),
        "missing type param: {stdout}"
    );
    assert!(
        stdout.contains("  interface _Named\n    def name: () -> String\n  end"),
        "missing embedded RBS: {stdout}"
    );
}

#[test]
fn verbose_shows_file_names() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("a.rb");
    fs::write(&rb_file, RB4).expect("failed to write");

    let output = tyda_bin()
        .arg("--verbose")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("a.rb"),
        "verbose should print file name to stderr, got: {stderr}"
    );
    assert!(
        stderr.contains("ms"),
        "verbose should print timing, got: {stderr}"
    );
}

#[test]
fn debug_shows_timing_report() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("holes.rb");
    fs::write(&rb_file, RB5).expect("failed to write");

    let output = tyda_bin()
        .arg("--debug")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("DEBUG summary"),
        "debug should print summary, got: {stderr}"
    );
    assert!(
        stderr.contains("DEBUG file"),
        "debug should print file timings, got: {stderr}"
    );
    assert!(
        stderr.contains("DEBUG holes"),
        "debug should print hole summary, got: {stderr}"
    );
    assert!(
        stderr.contains("DEBUG hole"),
        "debug should print per-hole explain, got: {stderr}"
    );
    assert!(
        stderr.contains("DEBUG scenario_seed_begin"),
        "debug should print scenario seed, got: {stderr}"
    );
    assert!(
        stderr.contains("DEBUG hole_heat rank="),
        "debug should print hole heatmap, got: {stderr}"
    );
    assert!(
        stderr.contains("DEBUG unresolved rank="),
        "debug should print unresolved ranking, got: {stderr}"
    );
    assert!(
        stderr.contains("DEBUG collectors enabled="),
        "debug should print collector summary, got: {stderr}"
    );
}

#[test]
fn coverage_flag_outputs_deterministic_json_report() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("coverage.rb");
    fs::write(
        &rb_file,
        "class Widget\n  def answer = 42\n\n  def echo(value)\n    value\n  end\nend\n\nWidget.new.answer\nCoverageMissingConstant.call\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["files"]["discovered"], 1);
    assert_eq!(report["files"]["analyzed"], 1);
    let total = report["declarations"]["total"]
        .as_u64()
        .expect("declaration total should be an integer")
        + report["references"]["total"]
            .as_u64()
            .expect("reference total should be an integer");
    let typed = report["declarations"]["typed"]
        .as_u64()
        .expect("declaration typed should be an integer")
        + report["references"]["typed"]
            .as_u64()
            .expect("reference typed should be an integer");
    let untyped = report["declarations"]["untyped"]
        .as_u64()
        .expect("declaration untyped should be an integer")
        + report["references"]["untyped"]
            .as_u64()
            .expect("reference untyped should be an integer");
    let unknown = report["declarations"]["unknown"]
        .as_u64()
        .expect("declaration unknown should be an integer")
        + report["references"]["unknown"]
            .as_u64()
            .expect("reference unknown should be an integer");
    assert!(
        report["declarations"]["total"]
            .as_u64()
            .is_some_and(|count| count > 0)
    );
    assert_eq!(total, typed + untyped + unknown);
    assert!(
        typed > 0,
        "a literal-returning method should be typed: {report}"
    );
    assert!(
        report["references"]["untyped"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "an uncalled parameter should remain untyped: {report}"
    );
    assert!(
        report["references"]["unknown"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "an unresolved constant receiver should be unknown: {report}"
    );
    assert!(
        report["by_kind"]["constant_reference"]["unknown"]
            .as_u64()
            .is_some_and(|count| count > 0)
    );
    assert!(
        report["by_kind"]["method_return"]["total"]
            .as_u64()
            .is_some_and(|count| count >= 2)
    );
    assert!(
        report["declarations"]["type_coverage_percent"]
            .as_f64()
            .is_some()
    );
    assert!(
        report["references"]["tracking_coverage_percent"]
            .as_f64()
            .is_some()
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("class Widget"));

    let repeated = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(repeated.status.success());
    assert_eq!(output.stdout, repeated.stdout);
}

#[test]
fn coverage_includes_arguments_of_unresolved_receiver_calls() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("unknown_receiver.rb");
    fs::write(
        &rb_file,
        "def invoke(receiver)\n  receiver.call(\"value\".length)\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    assert_eq!(report["references"]["total"], 3);
    assert_eq!(report["by_kind"]["method_call"]["total"], 2);
    assert_eq!(report["by_kind"]["method_call"]["typed"], 1);
    assert_eq!(report["by_kind"]["method_call"]["unknown"], 1);
}

#[test]
fn coverage_includes_arguments_appended_to_a_string() {
    let by_kind =
        coverage_by_kind("def text\n  s = +\"\"\n  s << \"value\".length.to_s\n  s\nend\n");
    // `+""`, `<<`, and the two calls inside the argument of `<<`.
    assert_eq!(by_kind["method_call"]["total"], 4);
    assert_eq!(by_kind["method_call"]["typed"], 4);
}

#[test]
fn coverage_counts_methods_a_source_dsl_call_declares() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("delegators.rb");
    fs::write(
        &rb_file,
        concat!(
            "require \"forwardable\"\n",
            "class Basket\n",
            "  extend Forwardable\n",
            "  def_delegators :items, :size\n",
            "  def items = [1, 2]\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let rbs = tyda_bin()
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    let rbs = String::from_utf8_lossy(&rbs.stdout).into_owned();
    assert!(rbs.contains("def size: -> Integer"), "{rbs}");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    // `items` and the delegated `size`: both are printed, so both are declarations.
    assert_eq!(report["by_kind"]["method_return"]["total"], 2);
    assert_eq!(report["by_kind"]["method_return"]["typed"], 2);
}

#[test]
fn coverage_walks_blocks_chained_on_untyped_receivers() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("untyped_chain.rb");
    fs::write(
        &rb_file,
        concat!(
            "class Chain\n",
            "  def self.extra\n",
            "    Other.value\n",
            "  end\n",
            "\n",
            "  def self.run\n",
            "    [1].then { |list| [list, list.extra] }\n",
            "      .tap { |list, _| list.size }\n",
            "      .tap { |_, value| value.log }\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    // `then` gives `untyped` here, and the middle `tap` block still counts `list` and `size`.
    assert_eq!(report["by_kind"]["value"]["total"], 4);
    assert_eq!(report["by_kind"]["method_call"]["total"], 7);
}

fn coverage_by_kind(source: &str) -> serde_json::Value {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("coverage.rb");
    fs::write(&rb_file, source).expect("failed to write");
    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    report["by_kind"].clone()
}

fn coverage_by_kind_of_files(files: &[(&str, &str)]) -> serde_json::Value {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    for (name, source) in files {
        fs::write(dir.path().join(name), source).expect("failed to write");
    }
    let output = tyda_bin()
        .arg("--coverage")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    report["by_kind"].clone()
}

#[test]
fn coverage_counts_calls_to_later_methods_with_their_resolved_return() {
    // `state` and `build_state` are defined after their calls, and no walk of `run` sees their
    // returns. Hover shows `String` for each call, so coverage counts them as typed.
    let by_kind = coverage_by_kind(concat!(
        "class Worker\n",
        "  def run\n",
        "    state.size\n",
        "  end\n",
        "\n",
        "  def state\n",
        "    @state ||= build_state\n",
        "  end\n",
        "\n",
        "  def build_state\n",
        "    \"ready\"\n",
        "  end\n",
        "end\n",
    ));
    for kind in ["value", "method_call"] {
        assert_eq!(by_kind[kind]["typed"], by_kind[kind]["total"], "{by_kind}");
    }
    assert_eq!(by_kind["method_call"]["total"], 3);
}

#[test]
fn coverage_counts_cross_file_calls_with_their_resolved_return() {
    let by_kind = coverage_by_kind_of_files(&[
        (
            "a.rb",
            "class Caller\n  def run\n    Helper.new.name\n  end\nend\n",
        ),
        (
            "b.rb",
            "class Helper\n  def name\n    \"helper\"\n  end\nend\n",
        ),
    ]);
    assert_eq!(by_kind["method_call"]["total"], 2);
    assert_eq!(by_kind["method_call"]["typed"], 2, "{by_kind}");
}

/// A module method that calls `super` is read again with its defaults. A default of
/// `self.class` is the class of whichever class includes the module, here in another file.
#[test]
fn coverage_counts_a_module_default_of_self_class_with_the_including_class() {
    let by_kind = coverage_by_kind_of_files(&[
        (
            "linear.rb",
            concat!(
                "module Linear\n",
                "  def ancestors(skope: self.class)\n",
                "    return super if frozen?\n",
                "\n",
                "    skope.none\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "namespace.rb",
            "class Namespace\n  include Linear\n\n  def self.none = [:none]\nend\n",
        ),
    ]);
    assert_eq!(by_kind["method_call"]["total"], 3);
    assert_eq!(by_kind["method_call"]["typed"], 3, "{by_kind}");
    // The parameter's own name in the signature stays untyped.
    assert_eq!(by_kind["value"]["typed"], 2, "{by_kind}");
}

/// A class method's self call reaches the inherited scope `active`, not the instance reader of
/// the `active` column, even when the scope is in another file.
#[test]
fn class_method_self_call_reaches_scope_named_like_a_column() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let files = [
        (
            "config/application.rb",
            "module Dummy; class Application; end; end\n",
        ),
        (
            "db/schema.rb",
            concat!(
                "ActiveRecord::Schema[7.1].define(version: 1) do\n",
                "  create_table \"enumerations\", force: :cascade do |t|\n",
                "    t.boolean \"active\", default: true, null: false\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/enumeration.rb",
            "class Enumeration < ActiveRecord::Base\n  scope :active, -> { where(active: true) }\nend\n",
        ),
        (
            "app/models/issue_priority.rb",
            concat!(
                "class IssuePriority < Enumeration\n",
                "  def self.active_count\n",
                "    priorities = active\n",
                "    priorities.size\n",
                "  end\n",
                "\n",
                "  def inactive? = !active\n",
                "end\n",
            ),
        ),
    ];
    for (path, content) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).expect("failed to create dir");
        fs::write(path, content).expect("failed to write");
    }
    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("def self.active_count: -> Integer\n"),
        "got: {stdout}"
    );
    assert!(stdout.contains("def inactive?: -> bool\n"), "got: {stdout}");
}

#[test]
fn coverage_resolves_self_calls_in_class_method_blocks_on_the_instance() {
    // A callback block runs on the record, so `limiter` is the instance method.
    let by_kind = coverage_by_kind(concat!(
        "module Limitable\n",
        "  extend ActiveSupport::Concern\n",
        "\n",
        "  def limiter = 1\n",
        "\n",
        "  class_methods do\n",
        "    def limit\n",
        "      after_create do\n",
        "        limiter.succ\n",
        "      end\n",
        "    end\n",
        "  end\n",
        "end\n",
    ));
    assert_eq!(by_kind["method_call"]["total"], 3, "{by_kind}");
    assert_eq!(by_kind["method_call"]["typed"], 2, "{by_kind}");
}

/// The schema gives `Issue` its column methods in every file, but its body, where `open` is a
/// scope, is in another file. `Issue.open` and `Issue.select` must not stop at the private
/// `Kernel#open` and `Kernel#select`.
#[test]
fn coverage_counts_schema_model_calls_named_like_private_kernel_methods() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let files = [
        (
            "config/application.rb",
            "module Dummy; class Application; end; end\n",
        ),
        (
            "db/schema.rb",
            concat!(
                "ActiveRecord::Schema[7.1].define(version: 1) do\n",
                "  create_table \"issues\", force: :cascade do |t|\n",
                "    t.boolean \"is_closed\"\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/issue.rb",
            "class Issue < ActiveRecord::Base\n  scope :open, -> { where(is_closed: false) }\nend\n",
        ),
        (
            "app/models/reminder.rb",
            "class Reminder\n  def self.issues = Issue.open\n  def self.ids = Issue.select(:id)\nend\n",
        ),
    ];
    for (path, content) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).expect("failed to create dir");
        fs::write(path, content).expect("failed to write");
    }
    let output = tyda_bin()
        .arg("--coverage")
        .arg(dir.path())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    let calls = &report["by_kind"]["method_call"];
    // Only `Issue.open` and `Issue.select` resolve to a type.
    assert_eq!(calls["total"], 5, "{calls}");
    assert_eq!(calls["typed"], 2, "{calls}");
}

#[test]
fn coverage_keeps_calls_on_unknown_results_below_typed() {
    // `@payload` is never written, so `payload` stays `untyped` and the call on it unknown.
    let by_kind = coverage_by_kind(concat!(
        "class Worker\n",
        "  def run\n",
        "    payload.size\n",
        "  end\n",
        "\n",
        "  def payload\n",
        "    @payload\n",
        "  end\n",
        "end\n",
    ));
    assert_eq!(by_kind["method_call"]["typed"], 0, "{by_kind}");
    assert_eq!(by_kind["method_call"]["untyped"], 1, "{by_kind}");
    assert_eq!(by_kind["method_call"]["unknown"], 1, "{by_kind}");
}

#[test]
fn coverage_walks_blocks_chained_on_deferred_receivers() {
    let by_kind = coverage_by_kind(concat!(
        "class Chain\n",
        "  def run\n",
        "    Marshal.load(\"\").tap { |item| item.save }.tap { |item| item.log }\n",
        "  end\n",
        "end\n",
    ));
    // `Marshal.load` stays a reference until the end, and both blocks still count.
    assert_eq!(by_kind["value"]["total"], 2);
    assert_eq!(by_kind["method_call"]["total"], 5);
}

#[test]
fn coverage_counts_the_typed_walk_of_a_block() {
    // The first walk of each block does not know `item` yet: the `map` block is walked once
    // without its declared parameter types, and the `tap` blocks wait for `later`.
    for source in [
        "class Chain\n  def run = [1].map { |item| item.to_s }\nend\n",
        concat!(
            "class Chain\n",
            "  def run = later.tap { |item| item.size }.tap { |item| item.size }\n",
            "  def later = \"x\"\n",
            "end\n",
        ),
    ] {
        let by_kind = coverage_by_kind(source);
        for kind in ["value", "method_call"] {
            assert_eq!(
                by_kind[kind]["typed"], by_kind[kind]["total"],
                "{kind} in {source}: {by_kind}"
            );
        }
    }
}

#[test]
fn coverage_keeps_narrowed_receivers_in_yielding_blocks() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("narrowed_yield.rb");
    fs::write(
        &rb_file,
        concat!(
            "class Paths\n",
            "  def each_path(paths)\n",
            "    paths.transform_values do |value|\n",
            "      if value.is_a?(Array)\n",
            "        value.map { |path| yield path }\n",
            "      else\n",
            "        yield value\n",
            "      end\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    // The yield pre-scan sees `value` without the `is_a?` narrowing; only the body walk counts.
    assert_eq!(report["by_kind"]["value"]["typed"], 1);
}

#[test]
fn coverage_keeps_call_sites_decided_by_local_hash_key_facts() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("hash_key_fact.rb");
    fs::write(
        &rb_file,
        "class Picker\n  def pick(given)\n    opts = given || {}\n    opts[:key] = \"value\"\n    opts[:key]\n  end\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    // `opts[:key]` and its receiver stay observed although the fact decides the result.
    assert_eq!(report["references"]["total"], 7);
    assert_eq!(report["by_kind"]["method_call"]["total"], 1);
    assert_eq!(report["by_kind"]["value"]["total"], 5);
    assert_eq!(report["by_kind"]["method_return"]["typed"], 1);
}

#[test]
fn coverage_resolves_cross_file_references_after_workspace_merge() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("producer.rb"),
        "class Producer\n  def value = 42\nend\n",
    )
    .expect("failed to write producer");
    fs::write(
        dir.path().join("consumer.rb"),
        "class Consumer\n  def value = Producer.new.value\n  def producer_class = Producer\nend\n\nConsumer.new.value\n",
    )
    .expect("failed to write consumer");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(dir.path())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    assert_eq!(report["files"]["discovered"], 2);
    assert_eq!(report["files"]["analyzed"], 2);
    assert!(
        report["by_kind"]["constant_reference"]["typed"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "a class defined in another source file should be tracked: {report}"
    );
    assert_eq!(report["by_kind"]["constant_reference"]["unknown"], 0);
    assert!(
        report["by_kind"]["method_call"]["typed"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "a method call resolved through the workspace should be typed: {report}"
    );
}

#[test]
fn coverage_records_calls_inside_an_argument_appended_to_a_string() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("label.rb");
    fs::write(
        &rb_file,
        r#"class Label
  def suffix = "x"
  def text
    s = +""
    s << suffix.upcase
    s << " (#{suffix.upcase})"
    s
  end
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    // `+@`, both `<<`, and `suffix` and `upcase` inside each argument.
    assert_eq!(report["by_kind"]["method_call"]["total"], 7, "{report}");
    assert_eq!(report["by_kind"]["method_call"]["typed"], 7, "{report}");
}

#[test]
fn coverage_keeps_a_mixin_call_on_a_class_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("base.rb"),
        "module Greeting\n  def hi = 1\nend\n\nclass Base\nend\n",
    )
    .expect("failed to write base");
    fs::write(dir.path().join("setup.rb"), "Base.include Greeting\n")
        .expect("failed to write setup");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(dir.path())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    // The receiver and the argument in setup.rb stay reference sites.
    assert_eq!(
        report["by_kind"]["constant_reference"]["total"], 3,
        "{report}"
    );
    assert_eq!(report["by_kind"]["constant_reference"]["typed"], 3);

    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(
        rbs.contains("class Base\n  include Greeting\nend"),
        "the mixin is still applied: {rbs}"
    );
}

#[test]
fn coverage_types_splat_argument_resolved_from_caller_block() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("packager.rb");
    fs::write(
        &rb_file,
        r#"class Packager
  def release
    path = nil
    step { path = build }
    step { publish(path) }
  end

  def step = yield
  def build = "pkg.gem"

  def publish(path)
    run(["gem", *command, path])
  end

  def command = ["push"]
  def run(args) = args
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    assert_eq!(report["by_kind"]["method_parameter"]["total"], 2);
    assert_eq!(
        report["by_kind"]["method_parameter"]["typed"], 2,
        "a splat argument whose parts are known should not stay deferred: {report}"
    );
}

#[test]
fn coverage_binds_constructor_ivar_through_inherited_self_call() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("holder.rb");
    fs::write(
        &rb_file,
        r#"class Holder
  def initialize(value)
    @value = value
  end
end

class Base
  def update(record) = handle(record)
end

class Sub < Base
  def handle(record) = build(record)
  def build(record) = Holder.new(record)
end

class Caller
  def run(item) = Base.new.update(item.record)
end

Sub.new.build("r")
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    assert_eq!(report["by_kind"]["instance_variable"]["total"], 1);
    assert_eq!(
        report["by_kind"]["instance_variable"]["unknown"], 0,
        "a caller's parameter marker must not leak into the ivar: {report}"
    );
}

#[test]
fn coverage_types_a_call_on_a_class_the_statement_loads() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("task.rb"),
        "class Task\n  def initialize(name)\n    @name = name\n  end\n\n  def name\n    @name.to_s\n  end\nend\n",
    )
    .expect("failed to write task");
    fs::write(
        dir.path().join("file_task.rb"),
        "require_relative \"task\"\nclass FileTask < Task\nend\n",
    )
    .expect("failed to write file_task");
    fs::write(
        dir.path().join("creation_task.rb"),
        "require_relative \"file_task\"\nclass CreationTask < FileTask\n  def needed?\n    !File.exist?(name)\n  end\nend\n",
    )
    .expect("failed to write creation_task");

    let output = tyda_bin()
        .arg("--coverage")
        .arg(dir.path())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    // Walking `!File.exist?(name)` loads `Task` from the other file only after `name` was
    // inferred, so the value pass must see the loaded class: `exist?` and `!` are typed.
    // `name` reads `Task#name`, which is as untyped as `@name.to_s`, not `Module#name`.
    assert_eq!(report["by_kind"]["method_call"]["typed"], 2, "{report}");
    assert_eq!(report["by_kind"]["method_call"]["total"], 4, "{report}");
}

#[test]
fn coverage_types_a_collection_the_last_block_statement_widens() {
    let by_kind = coverage_by_kind(concat!(
        "class Release\n",
        "  def ids(commits)\n",
        "    pr_ids = Set.new\n",
        "    commits.each_slice(15).with_index do |batch, index|\n",
        "      result = `gh #{batch.join(\",\")}`.strip\n",
        "      unless result.empty?\n",
        "        result.split(\"\\n\").each do |pr_number|\n",
        "          pr_id = pr_number.to_i\n",
        "          next if index == 0\n",
        "          pr_ids.add(pr_id)\n",
        "        end\n",
        "      end\n",
        "    end\n",
        "    pr_ids.to_a\n",
        "  end\n",
        "end\n",
    ));
    // Walking `pr_ids.add(pr_id)` widens `pr_ids` to `Set[Integer]`, which the value pass of the
    // same statement reads: `pr_ids` and `add` there are typed.
    assert_eq!(by_kind["value"]["typed"], 9, "{by_kind}");
    assert_eq!(by_kind["method_call"]["typed"], 8, "{by_kind}");
}

#[test]
fn push_after_a_block_keeps_the_elements_the_block_appended() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("app.rb"),
        concat!(
            "class App\n",
            "  def default_task_name = \"default\"\n",
            "\n",
            "  def collect(args)\n",
            "    @tasks = []\n",
            "    args.each do |arg|\n",
            "      @tasks << arg unless arg.start_with?(\"-\")\n",
            "    end\n",
            "    @tasks.push(default_task_name) if @tasks.empty?\n",
            "  end\n",
            "\n",
            "  def prepend_local(args)\n",
            "    names = []\n",
            "    args.each { |arg| names << arg }\n",
            "    names.unshift(\"first\")\n",
            "  end\n",
            "\n",
            "  def concat_local(args)\n",
            "    names = []\n",
            "    args.each { |arg| names << arg }\n",
            "    names.concat([\"last\"])\n",
            "  end\n",
            "end\n",
            "\n",
            "App.new.collect([\"a\"])\n",
            "App.new.prepend_local([\"a\"])\n",
            "App.new.concat_local([\"a\"])\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // The block appends elements typed only by the callers, so the array stays unsettled until
    // they are known: the push after the block must not settle it as holding only its own value.
    for line in [
        "  def collect: (Array[String] args) -> Array[String]?\n",
        "  def prepend_local: (Array[String] args) -> Array[String]\n",
        "  def concat_local: (Array[String] args) -> Array[String]\n",
    ] {
        assert!(stdout.contains(line), "{stdout}");
    }
}

#[test]
fn concat_of_another_methods_return_keeps_its_elements() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("claims.rb"),
        concat!(
            "class Claims\n",
            "  def compute(records)\n",
            "    destroys = []\n",
            "    _creates, removed = diff(records)\n",
            "    destroys.concat(removed)\n",
            "    destroys << :extra\n",
            "  end\n",
            "\n",
            "  def diff(records) = [[records], [:stale]]\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `diff` is not typed yet when `compute` is walked, so `removed` is a part of its return
    // and its elements join `destroys` once the returns are known.
    assert!(
        stdout.contains("  def compute: (untyped records) -> Array[:extra | :stale]\n"),
        "{stdout}"
    );
}

#[test]
fn known_issue_array_a_block_filled_drops_elements_typed_by_callers() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("names.rb"),
        concat!(
            "class Names\n",
            "  def seeded(args)\n",
            "    names = [3]\n",
            "    args.each { |arg| names << arg }\n",
            "    names.push(1)\n",
            "  end\n",
            "\n",
            "  def first_name(args)\n",
            "    names = []\n",
            "    args.each { |arg| names << arg }\n",
            "    names.first\n",
            "  end\n",
            "end\n",
            "\n",
            "Names.new.seeded([\"a\"])\n",
            "Names.new.first_name([\"a\"])\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: the first pass types `arg` as `untyped`, and joining `[3]` with `[3, untyped]`
    // after the block, or `first` on `Array[untyped]`, drops it, so the return looks settled and
    // is not typed again with the callers' `Array[String]`. The scenario path gives
    // `Array[String | 1 | 3]` and `String?`.
    assert!(
        stdout.contains("  def seeded: (Array[String] args) -> Array[1 | 3]\n"),
        "known issue fixed; drop this check and assert `-> Array[String | 1 | 3]`: {stdout}"
    );
    assert!(
        stdout.contains("  def first_name: (Array[String] args) -> nil\n"),
        "known issue fixed; drop this check and assert `-> String?`: {stdout}"
    );
}

#[test]
fn coverage_flag_rejects_display_and_diagnostic_modes() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("coverage.rb");
    fs::write(&rb_file, "def answer = 42\n").expect("failed to write");

    for conflicting_flag in ["--debug", "--diagnostics", "--verbose"] {
        let output = tyda_bin()
            .arg("--coverage")
            .arg(conflicting_flag)
            .arg(rb_file.to_str().unwrap())
            .output()
            .expect("failed to run");
        assert!(
            !output.status.success(),
            "{conflicting_flag} should be rejected"
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("--coverage"));
    }
}

#[test]
fn diagnostics_flag_outputs_json_lines() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("missing.rb");
    fs::write(
        &rb_file,
        "class Widget\n  def identity = object_id\nend\n\nWidget.new.missing\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("class A"),
        "diagnostics mode should not render RBS, got: {stdout}"
    );
    let first_line = stdout.lines().next().expect("expected diagnostic JSON");
    assert_eq!(
        stdout.lines().count(),
        1,
        "universal Object methods should not be reported as missing: {stdout}"
    );
    let diagnostic: serde_json::Value =
        serde_json::from_str(first_line).expect("diagnostic should be JSON");
    assert_eq!(diagnostic["code"], "missing_method");
    assert_eq!(diagnostic["severity"], "warning");
    assert_eq!(diagnostic["method_name"], "missing");
    assert_eq!(diagnostic["line"], 5);
    assert!(
        diagnostic["message"]
            .as_str()
            .is_some_and(|message| message.contains("missing")),
        "diagnostic message should name missing method: {diagnostic:?}"
    );
}

#[test]
fn rails_app_has_the_stdlib_core_methods_rails_loads_at_boot() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(dir.path().join("app/models")).expect("failed to create app/models");
    fs::write(
        dir.path().join("app/models/setting.rb"),
        concat!(
            "class Setting\n",
            "  def dump(v) = v.to_yaml\n",
            "end\n",
            "Setting.new.dump(\"x\")\n",
        ),
    )
    .expect("failed to write source");
    let diagnostics = |with_rails: bool| {
        let gemfile = dir.path().join("Gemfile");
        if with_rails {
            fs::write(&gemfile, "source \"https://rubygems.org\"\ngem \"rails\"\n")
                .expect("failed to write Gemfile");
        } else {
            let _ = fs::remove_file(&gemfile);
        }
        let output = tyda_bin()
            .arg("--diagnostics")
            .arg(dir.path().to_str().unwrap())
            .output()
            .expect("failed to run");
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).to_string()
    };
    // Rails requires `yaml` while it boots, so `String#to_yaml` exists without a require.
    let with_rails = diagnostics(true);
    assert!(!with_rails.contains("to_yaml"), "{with_rails}");
    let without_rails = diagnostics(false);
    assert!(without_rails.contains("String#to_yaml"), "{without_rails}");
}

#[test]
fn diagnostics_replay_truthiness_for_optional_parameters() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("optional_truthiness.rb");
    fs::write(
        &rb_file,
        concat!(
            "class GuardedReceiver\n",
            "  def text = \"value\"\n",
            "  #: () -> untyped\n",
            "  def self.dynamic_value = nil\n",
            "  def self.default_only(value = nil)\n",
            "    value.missing if value\n",
            "  end\n",
            "  def self.existing(value = nil)\n",
            "    value.text if value\n",
            "  end\n",
            "  def self.known_missing(value = nil)\n",
            "    value.missing if value\n",
            "  end\n",
            "  def self.explicit_nil(value = nil)\n",
            "    value.missing if value\n",
            "  end\n",
            "  def self.dynamic(value = nil)\n",
            "    value.missing if value\n",
            "  end\n",
            "end\n",
            "GuardedReceiver.default_only\n",
            "GuardedReceiver.existing(GuardedReceiver.new)\n",
            "GuardedReceiver.known_missing(GuardedReceiver.new)\n",
            "GuardedReceiver.explicit_nil(nil)\n",
            "GuardedReceiver.dynamic(GuardedReceiver.dynamic_value)\n",
        ),
    )
    .expect("failed to write Ruby source");

    let output = tyda_bin()
        .current_dir(dir.path())
        .arg("--diagnostics")
        .arg(&rb_file)
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic should be JSON"))
        .collect();
    let missing: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic["code"] == "missing_method" && diagnostic["method_name"] == "missing"
        })
        .collect();
    assert_eq!(
        missing.len(),
        1,
        "only the known receiver should report a missing method: {diagnostics:?}"
    );
    assert_eq!(missing[0]["unresolved_method"], "GuardedReceiver#missing");
    assert!(
        !diagnostics.iter().any(|diagnostic| {
            diagnostic["code"] == "missing_method" && diagnostic["method_name"] == "text"
        }),
        "a known method on the narrowed receiver must remain resolved: {diagnostics:?}"
    );
}

// The reader's writers live in `base.rb`, so `noteable` stays a reference in `notes.rb`
// whether or not an `is_a?` guard narrows it.
#[test]
fn diagnostics_type_guard_on_reader_from_another_file_keeps_it_deferred() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("base.rb"),
        concat!(
            "class Base\n",
            "  attr_reader :noteable\n",
            "  def initialize(noteable: nil) = @noteable = noteable\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("notes.rb"),
        concat!(
            "class Notes < Base\n",
            "  def plain = noteable.project\n",
            "  def guarded\n",
            "    if noteable.is_a?(String)\n",
            "      1\n",
            "    else\n",
            "      noteable.project\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("NilClass#project"),
        "the guard must not read the reader as the partial `nil` of another file: {stdout}"
    );
}

#[test]
fn known_issue_setter_call_on_a_parameter_does_not_reach_the_ivar() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a.rb"),
        concat!(
            "class Conn\n",
            "  attr_accessor :session\n",
            "  def initialize\n",
            "    @session = nil\n",
            "  end\n",
            "end\n",
            "class Session\n",
            "  def attach(conn)\n",
            "    conn.session = self\n",
            "  end\n",
            "end\n",
            "Session.new.attach(Conn.new)\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: `conn` is a `Conn`, so `conn.session = self` writes a `Session` into
    // `@session` and the reader is `Session?` (the scenario path gets this right). The CLI
    // keeps only the `nil` from `initialize`, so the reader is `nil`, which is unsound.
    assert!(
        stdout.contains("  def session: -> nil\n"),
        "known issue fixed; drop this check and assert `def session: -> Session?`: {stdout}"
    );
}

/// Writes a Rails project whose `imports` table has four text columns, and returns the
/// rendered RBS for `app/` with the generated accessors included.
fn render_import_model(model_body: &str) -> String {
    render_import_model_with_files(model_body, &[])
}

fn render_import_model_with_files(model_body: &str, files: &[(&str, &str)]) -> String {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    for (path, source) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("failed to create dir");
        fs::write(path, source).expect("failed to write file");
    }
    fs::create_dir_all(dir.path().join("config")).expect("failed to create config");
    fs::create_dir_all(dir.path().join("db")).expect("failed to create db");
    fs::create_dir_all(dir.path().join("app/models")).expect("failed to create app/models");
    fs::write(
        dir.path().join("config/application.rb"),
        "module Dummy; class Application; end; end\n",
    )
    .expect("failed to write application.rb");
    fs::write(
        dir.path().join("db/schema.rb"),
        concat!(
            "ActiveRecord::Schema[7.1].define(version: 1) do\n",
            "  create_table \"imports\", force: :cascade do |t|\n",
            "    t.text \"settings\"\n",
            "    t.text \"options\"\n",
            "    t.text \"avatar\"\n",
            "    t.text \"note\"\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write schema.rb");
    fs::write(
        dir.path().join("app/models/import.rb"),
        format!(
            "class ApplicationRecord < ActiveRecord::Base; end\nclass Import < ApplicationRecord\n{model_body}end\n"
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().join("app").to_str().unwrap())
        .arg("--include-synthetic-dsl-methods")
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn replaced_column_accessors_do_not_read_the_schema_column_type() {
    let stdout = render_import_model(concat!(
        "  serialize :settings\n",
        "  mount_uploader :avatar, AvatarUploader\n",
        "  def a = settings\n",
        "  def b = avatar\n",
        "  def c = note\n",
    ));
    for line in [
        "  def settings: -> untyped\n",
        "  def settings=: (untyped settings) -> untyped\n",
        "  def avatar: -> untyped\n",
        "  def a: -> untyped\n",
        "  def b: -> untyped\n",
        "  def c: -> String?\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn concern_macros_replace_only_columns_they_may_define() {
    let concern = concat!(
        "module Columns\n",
        "  extend ActiveSupport::Concern\n",
        "  class_methods do\n",
        "    def sanitizes(*attrs)\n",
        "      before_validation { attrs.each { |attr| public_send(attr) } }\n",
        "      validates_each(*attrs) { |record, attr, value| }\n",
        "    end\n",
        "    def mounts(*names) = mount_through(*names)\n",
        "    def mount_through(*names) = mount_uploader(*names)\n",
        "    def defines(name) = define_method(name) { 1 }\n",
        "    def tracks(*names) = track_changes(*names)\n",
        "  end\n",
        "end\n",
    );
    let stdout = render_import_model_with_files(
        concat!(
            "  include Columns\n",
            "  sanitizes :note\n",
            "  mounts :avatar\n",
            "  defines :options\n",
            "  tracks :settings\n",
        ),
        &[("app/models/concerns/columns.rb", concern)],
    );
    for line in [
        "  def note: -> String?\n",
        "  def note=: (String? note) -> String?\n",
        "  def avatar: -> untyped\n",
        "  def avatar=: (untyped avatar) -> untyped\n",
        "  def options=: (untyped options) -> untyped\n",
        "  def settings: -> untyped\n",
        "  def settings=: (untyped settings) -> untyped\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn concern_macro_replaces_only_the_column_bound_to_a_defining_parameter() {
    let concern = concat!(
        "module Durations\n",
        "  extend ActiveSupport::Concern\n",
        "  class_methods do\n",
        "    def duration_reader(virtual_attribute, source_attribute)\n",
        "      define_method(virtual_attribute) { format_duration(source_attribute) }\n",
        "    end\n",
        "    def duration_writer(virtual_attribute, source_attribute, parameters = {})\n",
        "      duration_reader(virtual_attribute, source_attribute)\n",
        "      define_method(\"#{virtual_attribute}=\") do |value|\n",
        "        assign_attributes(source_attribute => value)\n",
        "      end\n",
        "      validates virtual_attribute, allow_nil: true\n",
        "    end\n",
        "  end\n",
        "end\n",
    );
    let stdout = render_import_model_with_files(
        concat!(
            "  include Durations\n",
            "  duration_writer :note_in_words, :note\n",
        ),
        &[("app/models/concerns/durations.rb", concern)],
    );
    for line in [
        "  def note: -> String?\n",
        "  def note=: (String? note) -> String?\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn known_issue_method_reading_a_column_a_concern_macro_replaced_keeps_the_schema_type() {
    let concern = concat!(
        "module Columns\n",
        "  extend ActiveSupport::Concern\n",
        "  class_methods do\n",
        "    def mounts(*names) = mount_uploader(*names)\n",
        "  end\n",
        "end\n",
    );
    let stdout = render_import_model_with_files(
        concat!(
            "  include Columns\n",
            "  mounts :avatar\n",
            "  def a = avatar\n",
        ),
        &[("app/models/concerns/columns.rb", concern)],
    );
    assert!(
        stdout.contains("  def avatar: -> untyped\n"),
        "missing `def avatar: -> untyped`: {stdout}"
    );
    // Known issue: the macro is defined in another file, so the file-local pass still reads
    // the schema type. The scenario runner gives `def a: -> untyped`.
    assert!(
        stdout.contains("  def a: -> String?\n"),
        "known issue fixed: drop this check and assert `def a: -> untyped`: {stdout}"
    );
}

#[test]
fn known_issue_method_defined_after_helper_method_loses_its_return() {
    let stdout = render_rails_project(&[(
        "app/controllers/users_controller.rb",
        concat!(
            "class UsersController < ActionController::Base\n",
            "  helper_method :current_count\n",
            "\n",
            "  def current_count = 1\n",
            "end\n",
        ),
    )]);
    // Known issue: the method `helper_method` declares stands in for the definition that
    // follows it. The scenario runner gives `def current_count: -> 1`.
    assert!(
        stdout.contains("  def current_count: -> untyped\n"),
        "known issue fixed: drop this check and assert `def current_count: -> 1`: {stdout}"
    );
}

#[test]
fn known_issue_string_inflection_without_a_rails_gemfile_is_untyped() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    for (path, content) in [
        (
            "Gemfile.lock",
            "GEM\n  specs:\n    rails (7.1.0)\n\nDEPENDENCIES\n  rails\n",
        ),
        ("label.rb", "class Label\n  def text = \"x\"\nend\n"),
        (
            "badge.rb",
            concat!(
                "class Badge\n",
                "  def name = Label.new.text\n",
                "  def key = name.underscore\n",
                "end\n",
            ),
        ),
    ] {
        fs::write(dir.path().join(path), content).expect("failed to write");
    }
    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: only `Gemfile.lock` names Rails (a gem that depends on it through its
    // gemspec), so the registry that resolves the call after the merge does not know the
    // project runs Rails. With `gem "rails"` in the Gemfile this is `def key: -> String`.
    assert!(
        stdout.contains("  def key: -> untyped\n"),
        "known issue fixed: drop this check and assert `def key: -> String`: {stdout}"
    );
}

#[test]
fn column_accessor_overrides_keep_their_own_parameter_types() {
    let stdout = render_import_model(concat!(
        "  def note=(v)\n",
        "    @parsed = v.is_a?(Integer) ? v : nil\n",
        "  end\n",
        "  def parsed = @parsed\n",
        "  def note?(min) = min.is_a?(Integer) ? min : nil\n",
        "  def avatar(size = 1) = super()\n",
        "  def options = self[:options] || 1\n",
        "  def raw_options = self[:options]\n",
    ));
    for line in [
        "  def options: -> (String | 1)\n",
        "  def raw_options: -> String?\n",
        "  def note=: (untyped v) -> Integer?\n",
        "  def parsed: -> Integer?\n",
        "  def note?: (untyped min) -> Integer?\n",
        "  def avatar: (?Integer size) -> String?\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

/// Writes a Rails project from `files` (path, content) and returns the rendered RBS.
fn render_rails_project(files: &[(&str, &str)]) -> String {
    let dir = rails_project_dir(files);
    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn rails_project_dir(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let mut all = vec![
        ("Gemfile", "gem \"rails\"\n"),
        (
            "app/models/application_record.rb",
            "class ApplicationRecord < ActiveRecord::Base; end\n",
        ),
    ];
    all.extend_from_slice(files);
    for (path, content) in all {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).expect("failed to create dir");
        fs::write(path, content).expect("failed to write file");
    }
    dir
}

fn project_coverage_by_kind(dir: &std::path::Path) -> serde_json::Value {
    let output = tyda_bin()
        .arg("--coverage")
        .arg(dir)
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("coverage output should be JSON");
    report["by_kind"].clone()
}

#[test]
fn untyped_serialize_declares_its_accessors_beside_a_schema_column() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"queries\" do |t|\n    t.text \"filters\"\n    t.text \"column_names\"\n    t.string \"name\"\n  end\nend\n",
        ),
        (
            "app/models/query.rb",
            "class Query < ApplicationRecord\n  serialize :filters\n  serialize :column_names\n  def column_names=(names)\n    super(names)\n  end\n  def use = [filters, name]\nend\n",
        ),
    ]);
    for line in [
        "  def filters: -> untyped\n",
        "  def filters=: (untyped filters) -> untyped\n",
        "  def column_names: -> untyped\n",
        "  def column_names=: (untyped names) -> untyped\n",
        "  def use: -> [untyped, String?]\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn untyped_reader_override_reads_the_column_type_in_every_file() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"settings\" do |t|\n    t.text \"value\"\n  end\nend\n",
        ),
        (
            "app/models/setting.rb",
            concat!(
                "class Setting < ApplicationRecord\n",
                "  def value\n",
                "    v = read_attribute(:value)\n",
                "    v = YAML.safe_load(v) if v.is_a?(String)\n",
                "    v\n",
                "  end\n",
                "  def same_file = value\n",
                "end\n",
            ),
        ),
        (
            "app/services/setting_reader.rb",
            "class SettingReader\n  def other_file = Setting.new.value\nend\n",
        ),
    ]);
    for line in [
        "  def value: -> untyped\n",
        "  def same_file: -> String?\n",
        "  def other_file: -> String?\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn a_guarded_read_of_an_untyped_reader_override_narrows_the_column_type() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"auth_sources\" do |t|\n    t.string \"type\"\n    t.string \"account_password\"\n  end\nend\n",
        ),
        (
            "app/models/auth_source.rb",
            concat!(
                "class AuthSource < ApplicationRecord\n",
                "  def account_password = decode(read_attribute(:account_password))\n",
                "  def decode(value) = Object.const_get(:Codec).call(value)\n",
                "end\n",
            ),
        ),
        (
            "app/models/auth_source_ldap.rb",
            concat!(
                "class AuthSourceLdap < AuthSource\n",
                "  def guarded_bare\n",
                "    use_bare(account_password) if account_password.present?\n",
                "  end\n",
                "  def guarded_self\n",
                "    use_self(self.account_password) if self.account_password.present?\n",
                "  end\n",
                "  def use_bare(value) = value.size\n",
                "  def use_self(value) = value.size\n",
                "end\n",
            ),
        ),
    ]);
    for line in [
        "  def account_password: -> untyped\n",
        "  def use_bare: (String value) -> Integer\n",
        "  def use_self: (String value) -> Integer\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn alias_of_a_predicate_override_never_reads_a_class_method() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"versions\" do |t|\n    t.boolean \"prerelease\"\n  end\nend\n",
        ),
        (
            "app/models/version.rb",
            concat!(
                "class Version < ApplicationRecord\n",
                "  def self.prerelease = where(prerelease: true)\n",
                "  def prerelease? = !!to_gem_version.prerelease?\n",
                "  alias prerelease prerelease?\n",
                "  def update_prerelease\n",
                "    self[:prerelease] = prerelease\n",
                "  end\n",
                "end\n",
            ),
        ),
    ]);
    assert!(
        stdout.contains("  def update_prerelease: -> bool\n"),
        "missing `def update_prerelease: -> bool`: {stdout}"
    );
}

#[test]
fn typed_serialize_keeps_its_type_after_the_model_was_looked_up() {
    // The call on a constant loads the model, schema accessors included, before `serialize`.
    let stdout = render_import_model(concat!(
        "  def lookup = Import.first\n",
        "  serialize :options, type: Hash\n",
        "  def a = options\n",
    ));
    for line in [
        "  def options: -> Hash[untyped, untyped]\n",
        "  def options=: (Hash[untyped, untyped] options) -> Hash[untyped, untyped]\n",
        "  def a: -> Hash[untyped, untyped]\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn a_def_replaces_typed_serialize_accessors_wherever_it_is_written() {
    for body in [
        "  serialize :options, type: Hash\n  def options = 1\n",
        "  def options = 1\n  serialize :options, type: Hash\n",
        "  def lookup = Import.first\n  serialize :options, type: Hash\n  def options = 1\n",
    ] {
        let stdout = render_import_model(body);
        assert!(
            stdout.contains("  def options: -> 1\n"),
            "`def options` lost to `serialize` in:\n{body}\n{stdout}"
        );
    }
}

#[test]
fn abstract_method_overrides_in_other_files_read_the_same_as_the_lsp_display() {
    // `lsp::tests::display_reads_abstract_method_overrides_in_other_files_like_the_cli` checks
    // the same files in the LSP display.
    for (base, child, expected) in [
        (
            "module StuckJob\n  def run = track\n  def track = raise(NotImplementedError)\nend\n",
            "class ProjectWorker\n  include StuckJob\n  def track = \"project\"\nend\n",
            "  def run: -> \"project\"\n",
        ),
        (
            "module StuckJob\n  def run = track\n  def track = raise(NotImplementedError)\nend\n",
            "class ProjectWorker\n  include StuckJob\n  def track = Metrics.add_event(:x)\nend\n",
            "  def run: -> untyped\n",
        ),
        (
            "module StuckJob\n  def perform = track\n  def track = raise(NotImplementedError)\nend\n",
            "class ProjectWorker\n  include StuckJob\n  def track = Metrics.add_event(:x)\nend\n",
            "  def perform: -> void\n",
        ),
        (
            "class StuckJob\n  def run = track\n  def track = raise(NotImplementedError)\nend\n",
            "class ProjectWorker < StuckJob\n  def track = \"project\"\nend\n",
            "  def run: -> \"project\"\n",
        ),
    ] {
        let dir = tempfile::tempdir().expect("failed to create tempdir");
        fs::write(dir.path().join("stuck_job.rb"), base).expect("failed to write file");
        fs::write(dir.path().join("project_worker.rb"), child).expect("failed to write file");
        let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(expected),
            "missing `{}`: {stdout}",
            expected.trim()
        );
        assert!(stdout.contains("  def track: -> bot\n"), "{stdout}");
    }
}

#[test]
fn a_call_on_one_includer_reads_only_its_override_of_an_abstract_tail_call() {
    // `lsp::tests::display_reads_only_the_receivers_override_of_an_abstract_tail_call` checks
    // the LSP display of `report.rb`.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("tracker.rb"),
        concat!(
            "module Tracker\n",
            "  def run = track\n",
            "  def track = raise(NotImplementedError)\n",
            "end\n",
            "class ProjectTracker\n",
            "  include Tracker\n",
            "  def track = \"project\"\n",
            "end\n",
            "class GroupTracker\n",
            "  include Tracker\n",
            "  def track = :group\n",
            "end\n",
            "class SameFileReport\n",
            "  def group = GroupTracker.new.run\n",
            "end\n",
        ),
    )
    .expect("failed to write file");
    fs::write(
        dir.path().join("report.rb"),
        "class Report\n  def group = GroupTracker.new.run\nend\n",
    )
    .expect("failed to write file");
    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for class in ["class Report\n", "class SameFileReport\n"] {
        let body = stdout.split(class).nth(1).expect("class rendered");
        assert!(body.starts_with("  def group: -> :group\n"), "{stdout}");
    }
}

#[test]
fn a_later_convention_definition_does_not_make_the_found_definition_void() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("foo_job.rb"),
        concat!(
            "class FooJob\n",
            "  def perform(value) = value\n",
            "end\n",
            "class FooJob\n",
            "  def perform = mystery_call.frobnicate\n",
            "end\n",
        ),
    )
    .expect("failed to write file");
    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def perform: (untyped value) -> untyped\n"),
        "{stdout}"
    );
}

#[test]
fn void_by_convention_reads_the_same_as_the_lsp_display() {
    // `lsp::tests::display_reads_void_convention_returns_from_other_files_like_the_cli`
    // checks the same files in the LSP display.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    for (path, content) in [
        (
            "total.rb",
            "class Total\n  #: -> Integer\n  def self.compute = 1\nend\n",
        ),
        (
            "jobs.rb",
            concat!(
                "class TotalJob\n",
                "  def perform = Total.compute\n",
                "end\n",
                "class MysteryJob\n",
                "  def perform = mystery_call.frobnicate\n",
                "end\n",
            ),
        ),
        (
            "report.rb",
            concat!(
                "class Report\n",
                "  def total = TotalJob.new.perform\n",
                "  def mystery = MysteryJob.new.perform\n",
                "end\n",
            ),
        ),
    ] {
        fs::write(dir.path().join(path), content).expect("failed to write file");
    }
    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in ["  def total: -> Integer\n", "  def mystery: -> void\n"] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn batch_methods_on_a_relation_from_another_file_return_nil_with_a_block() {
    let stdout = render_rails_project(&[
        (
            "app/models/item.rb",
            "class Item < ApplicationRecord\nend\n",
        ),
        (
            "app/models/sweeper.rb",
            concat!(
                "class Sweeper\n",
                "  def each_item = Item.where(open: true).order(:id).find_each { |item| item }\n",
                "  def each_batch = Item.where(open: true).order(:id).find_in_batches { |batch| batch }\n",
                "  def each_relation = Item.where(open: true).order(:id).in_batches { |relation| relation }\n",
                "  def enumerator = Item.where(open: true).order(:id).find_each\n",
                "  def sizes = Item.where(open: true).order(:id).map { |item| item.id }\n",
                "end\n",
            ),
        ),
    ]);
    for line in [
        "  def each_item: -> nil\n",
        "  def each_batch: -> nil\n",
        "  def each_relation: -> nil\n",
        "  def enumerator: -> Enumerator[Item]\n",
        // Only calls whose block form differs keep the block until the receiver resolves; other
        // block calls on a receiver from another file are unchanged.
        "  def sizes: -> Array[Integer]\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn void_by_convention_follows_the_resolved_return_across_files() {
    let stdout = render_rails_project(&[
        (
            "app/models/total.rb",
            "class Total\n  #: -> Integer\n  def self.compute = 1\nend\n",
        ),
        (
            "app/models/member.rb",
            concat!(
                "class Member < ApplicationRecord\n",
                "  def set_total = Total.compute\n",
                "  def set_unknown = mystery_call.frobnicate\n",
                "end\n",
            ),
        ),
        (
            "app/models/report.rb",
            concat!(
                "class Report\n",
                "  def total = Member.new.set_total\n",
                "  def unknown = Member.new.set_unknown\n",
                "end\n",
            ),
        ),
    ]);
    for line in [
        "  def set_total: -> Integer\n",
        "  def set_unknown: -> void\n",
        "  def total: -> Integer\n",
        "  def unknown: -> void\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn known_issue_constant_declared_in_project_rbs_is_rendered_again() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(dir.path().join("sig")).expect("failed to create sig");
    fs::create_dir_all(dir.path().join("lib")).expect("failed to create lib");
    fs::write(dir.path().join("Gemfile"), "").expect("failed to write Gemfile");
    fs::write(
        dir.path().join("sig/hp.rbs"),
        "module Hp\n  VERSION: String\n  def self.x: () -> Integer\nend\n",
    )
    .expect("failed to write rbs");
    fs::write(
        dir.path().join("lib/hp.rb"),
        concat!(
            "module Hp\n",
            "  VERSION = \"1\"\n",
            "  LIMIT = 5\n",
            "  def self.x = 1\n",
            "  def self.y = 2\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().join("lib").to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("def self.x:"),
        "a method declared in sig/ is left out: {stdout}"
    );
    assert!(stdout.contains("  LIMIT: 5\n"), "missing LIMIT: {stdout}");
    // Known issue: `sig/` already declares `Hp::VERSION`, so loading the output next to
    // `sig/` fails with RBS::DuplicatedDeclarationError. Methods declared in `sig/` are left
    // out, but constants are rendered again (seen with the http and alba gems).
    assert!(
        stdout.contains("  VERSION: String\n"),
        "known issue fixed; drop this check and assert VERSION is not rendered: {stdout}"
    );
}

#[test]
fn call_with_arguments_on_a_deferred_module_function_takes_them() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("version.rb"),
        concat!(
            "module App\n",
            "  module Version\n",
            "    module_function\n",
            "\n",
            "    def major = 4\n",
            "\n",
            "    def to_s\n",
            "      [major].join(\".\")\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("check.rb"),
        concat!(
            "class Check\n",
            "  def parts = App::Version.to_s.split(\"+\")\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `App::Version.to_s` is a `module_function` in another file, so it stays a reference
    // until the files merge; `split` is typed again with its argument once `String` loads.
    assert!(stdout.contains("  def parts: -> [\"4\"]\n"), "{stdout}");
}

#[test]
fn filter_with_a_block_in_a_method_with_parameters_is_not_a_forward() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("repo.rb"),
        concat!(
            "class Repo\n",
            "  def self.matching(key)\n",
            "    items.filter { |item| item }\n",
            "  end\n",
            "  def self.items\n",
            "    [new]\n",
            "  end\n",
            "end\n",
            "class Probe\n",
            "  def run(key)\n",
            "    found = Repo.matching(key).first\n",
            "    found.name\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `matching(key)` does not pass `key` to `filter`, so `filter` is not `Kernel#select`
    // with that argument: `found` is never a `String`.
    assert!(!stdout.contains("String#name"), "{stdout}");
}

#[test]
fn known_issue_self_call_into_a_module_from_another_file_drops_ivar_facts() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("helper.rb"),
        concat!(
            "module Helper\n",
            "  def label_of(value) = value.to_s\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("svc.rb"),
        concat!(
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
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Known issue: `Helper#label_of` writes no ivar, so `@account` is still the `Acc` just
    // assigned. The same code in one file reports nothing, but the CLI treats a method from
    // another file as writing any ivar.
    assert!(
        stdout.contains("NilClass#save!"),
        "known issue fixed; drop this check and assert no NilClass#save!: {stdout}"
    );
}

/// A helper whose memoized reader renders `untyped`, read after `&.` guards. The other file
/// names a `Gitlab` constant, which turns on the plugin that types `strong_memoize`.
fn write_memoized_reader_project(dir: &std::path::Path) {
    let files = [
        (
            "helpers/appearances_helper.rb",
            concat!(
                "module AppearancesHelper\n",
                "  include Gitlab::Utils::StrongMemoize\n",
                "\n",
                "  def brand_image_path\n",
                "    return current_appearance.logo_path if current_appearance&.logo?\n",
                "\n",
                "    \"logo.svg\"\n",
                "  end\n",
                "\n",
                "  def brand_image_path_self\n",
                "    return self.current_appearance.logo_path if self.current_appearance&.logo?\n",
                "\n",
                "    \"logo.svg\"\n",
                "  end\n",
                "\n",
                "  def unguarded_logo_path\n",
                "    current_appearance.logo_path\n",
                "  end\n",
                "\n",
                "  def current_appearance\n",
                "    strong_memoize(:current_appearance) do\n",
                "      Appearance.current\n",
                "    end\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "models/appearance.rb",
            concat!(
                "class Appearance < ApplicationRecord\n",
                "  include CacheableAttributes\n",
                "\n",
                "  def logo_path = \"x\"\n",
                "\n",
                "  def logo? = true\n",
                "end\n",
            ),
        ),
        (
            "models/project_level.rb",
            concat!(
                "class ProjectLevel\n",
                "  def initialize(options:)\n",
                "    @summary ||= ::Gitlab::StageSummary.new(\n",
                "      current_user: options[:current_user]\n",
                "    ).data\n",
                "  end\n",
                "end\n",
            ),
        ),
    ];
    for (path, content) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).expect("failed to create dir");
        fs::write(path, content).expect("failed to write source");
    }
}

fn missing_method_lines_in(dir: &std::path::Path, file: &str) -> Vec<(u64, String)> {
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir)
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|diagnostic| {
            diagnostic["code"] == "missing_method"
                && diagnostic["path"]
                    .as_str()
                    .is_some_and(|path| path.ends_with(file))
        })
        .filter_map(|diagnostic| {
            Some((
                diagnostic["line"].as_u64()?,
                diagnostic["unresolved_method"].as_str()?.to_string(),
            ))
        })
        .collect()
}

#[test]
fn diagnostics_a_safe_navigation_guard_keeps_a_memoized_reader_non_nil() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    write_memoized_reader_project(dir.path());
    let missing = missing_method_lines_in(dir.path(), "appearances_helper.rb");
    assert!(
        !missing.iter().any(|(line, _)| *line == 5 || *line == 11),
        "the `&.` guard proves the reader non-nil: {missing:?}"
    );
}

#[test]
fn known_issue_unguarded_memoized_reader_is_nil_in_diagnostics_but_untyped_in_rbs() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    write_memoized_reader_project(dir.path());
    let rbs = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(
        String::from_utf8_lossy(&rbs.stdout).contains("  def current_appearance: -> untyped\n"),
        "{}",
        String::from_utf8_lossy(&rbs.stdout)
    );
    // Known issue: the method renders `untyped`, but the diagnostic sees a nilable value for
    // the unguarded call and reports `nil`.
    let missing = missing_method_lines_in(dir.path(), "appearances_helper.rb");
    assert!(
        missing.contains(&(17, "NilClass#logo_path".to_string())),
        "known issue fixed; drop this check and assert no report on line 17: {missing:?}"
    );
}

#[test]
fn diagnostics_class_body_blocks_destructure_a_single_yield() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let sig_dir = dir.path().join("sig");
    fs::create_dir_all(&sig_dir).expect("failed to create sig dir");
    fs::write(
        sig_dir.join("pair_source.rbs"),
        "class PairSource\n  def self.each: () { (untyped pair) -> void } -> void\nend\n",
    )
    .expect("failed to write RBS");
    let rb_file = dir.path().join("pair_consumer.rb");
    fs::write(
        &rb_file,
        concat!(
            "class PairConsumer\n",
            "  PairSource.each do |name, params|\n",
            "    opt = params.last.is_a?(Hash) ? params.pop : {}\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write Ruby source");

    let output = tyda_bin()
        .current_dir(dir.path())
        .arg("--diagnostics")
        .arg(&rb_file)
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic should be JSON"))
        .collect();
    assert!(
        !diagnostics.iter().any(|diagnostic| {
            diagnostic["code"] == "missing_method"
                && matches!(diagnostic["method_name"].as_str(), Some("last" | "pop"))
        }),
        "a single untyped yield destructured into two block parameters must not make the second parameter nil: {diagnostics:?}"
    );
}

#[test]
fn diagnostics_do_not_treat_yield_text_as_a_real_yield() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("yield_text.rb");
    fs::write(
        &rb_file,
        concat!(
            "class YieldTextOnly\n",
            "  def render\n",
            "    # yield appears only in this comment\n",
            "    \"yield appears only in this string\"\n",
            "  end\n",
            "end\n",
            "YieldTextOnly.new.render { |item| item.missing }\n",
        ),
    )
    .expect("failed to write Ruby source");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(&rb_file)
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic should be JSON"))
        .collect();
    assert!(
        !diagnostics.iter().any(|diagnostic| {
            diagnostic["code"] == "missing_method" && diagnostic["method_name"] == "missing"
        }),
        "yield text in a string must not make the block parameter nil: {diagnostics:?}"
    );
}

#[test]
fn diagnostics_suppress_calls_with_unreachable_arguments() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let sig_dir = dir.path().join("sig");
    fs::create_dir_all(&sig_dir).expect("failed to create sig dir");
    fs::write(
        sig_dir.join("models.rbs"),
        concat!(
            "class Namespace\n",
            "  def self.find: (Integer id) -> Namespace\n",
            "    | (String id) -> Namespace\n",
            "end\n",
            "class Group < Namespace\n",
            "  def require_dpop_for_manage_api_endpoints: -> bool\n",
            "end\n",
        ),
    )
    .expect("failed to write RBS");
    let rb_file = dir.path().join("dpop.rb");
    fs::write(
        &rb_file,
        concat!(
            "class Namespace; end\n",
            "class Group < Namespace; end\n",
            "class DpopAuth\n",
            "  def enabled?\n",
            "    group_id = nil\n",
            "    return false if group_id.nil?\n",
            "    Group.find(group_id)&.require_dpop_for_manage_api_endpoints\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write Ruby source");

    let output = tyda_bin()
        .current_dir(dir.path())
        .arg("--diagnostics")
        .arg(&rb_file)
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic should be JSON"))
        .collect();
    assert!(
        !diagnostics.iter().any(|diagnostic| {
            diagnostic["unresolved_method"] == "Namespace#require_dpop_for_manage_api_endpoints"
        }),
        "an unreachable Group.find argument must not infer Namespace for the safe-navigation receiver: {diagnostics:?}"
    );
}

#[test]
fn diagnostics_flag_suppresses_unreachable_presence_branch_methods() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("unreachable.rb");
    fs::write(
        &rb_file,
        concat!(
            "def example\n",
            "  attachments = nil\n",
            "  if attachments.present?\n",
            "    attachments.values\n",
            "  end\n",
            "end\n",
            "\n",
            "value = nil\n",
            "if value.presence\n",
            "  value.missing_method\n",
            "end\n",
            "\n",
            "blank_value = nil\n",
            "unless blank_value.blank?\n",
            "  blank_value.missing_method\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--dsl=+active_support_concern")
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.is_empty(),
        "unreachable missing method should not produce a diagnostic: {stdout}"
    );
}

#[test]
fn diagnostics_flag_honors_line_ignore_comments() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("ignored.rb");
    fs::write(
        &rb_file,
        r#"class Widget
  #: (String) -> Integer
  def foo(s)
    s.length
  end
end

class RecordC
  def data = { a: 1 }
end

class ConstructorC
  def initialize(value) = @value = value
end

RecordC.new.data[:c] # tyda: ignore[missing_record_key]
ConstructorC.new # tyda: ignore[arity_mismatch]

Widget.new.missing # tyda: ignore[missing_method]
Widget.new.foo(1) # tyda: ignore[argument_type_mismatch]
Widget.new.missing
Widget.new.foo(1)
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<(String, u64)> = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic JSON"))
        .map(|diagnostic| {
            (
                diagnostic["code"].as_str().unwrap().to_string(),
                diagnostic["line"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        diagnostics,
        vec![
            ("missing_method".to_string(), 21),
            ("argument_type_mismatch".to_string(), 22),
        ],
        "only the unsuppressed lines should remain: {stdout}"
    );
}

#[test]
fn diagnostics_flag_reports_unused_line_ignore_comments() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("unused_ignore.rb");
    fs::write(
        &rb_file,
        r#"class Widget
  #: (String) -> Integer
  def foo(s)
    s.length
  end
end

Widget.new.missing # tyda: ignore[argument_type_mismatch]
Widget.new.foo(1) # tyda: ignore[missing_method]
Widget.new.foo("ok") # tyda: ignore
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic JSON"))
        .collect();
    assert_eq!(
        diagnostics.len(),
        5,
        "unused ignores must be reported: {stdout}"
    );
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic["code"] == "missing_method" && diagnostic["line"] == 8)
    );
    assert!(diagnostics.iter().any(
        |diagnostic| diagnostic["code"] == "argument_type_mismatch" && diagnostic["line"] == 9
    ));
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic["code"] == "unused_ignore")
            .count(),
        3,
        "all non-matching ignores must be reported: {stdout}"
    );
}

#[test]
fn diagnostics_flag_suppresses_class_body_dsl_noise() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("dsl.rb");
    fs::write(
        &rb_file,
        r#"class Project < ApplicationRecord
  belongs_to :account
  has_many :items
  validates :name, presence: true
  before_validation :normalize
  scope :enabled, -> { nil }

  def run
    project_missing_runtime
  end
end

class Plain
  def run
    missing_runtime
    optional
  end
end

class API < Grape::API
  desc "list"
  tags ["items"]
  params do
    requires :id, type: Integer
    optional :name, type: String
  end
  route_setting :auth, true
  get ":id" do
    present :item, {}
  end
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let method_names: Vec<String> = stdout
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .expect("diagnostic should be JSON")["method_name"]
                .as_str()
                .expect("diagnostic should include method_name")
                .to_string()
        })
        .collect();
    assert_eq!(
        method_names,
        vec!["missing_runtime".to_string(), "optional".to_string()],
        "schema-less ActiveRecord calls and class-body DSL calls should be suppressed while plain Ruby method-body calls remain visible: {stdout}"
    );
    assert!(
        !stdout.contains("project_missing_runtime"),
        "unknown ActiveRecord schema must keep possible column readers open: {stdout}"
    );
}

#[test]
fn diagnostics_flag_resolves_rails_hash_like_accessors() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("failed to write Gemfile");
    let controllers_dir = dir.path().join("app").join("controllers");
    let models_dir = dir.path().join("app").join("models");
    fs::create_dir_all(&controllers_dir).expect("failed to create controllers dir");
    fs::create_dir_all(&models_dir).expect("failed to create models dir");
    fs::write(
        controllers_dir.join("items_controller.rb"),
        r#"class ItemsController < ActionController::Base
  def show
    params[:id]
    params.fetch(:name)
    request.remote_ip
    flash[:notice]
    session[:user_id]
    respond_to do |format|
      format.html { render }
    end
    missing_runtime
  end
end
"#,
    )
    .expect("failed to write controller");
    fs::write(
        models_dir.join("store.rb"),
        r#"class HashWithIndifferentAccess
end

class Store
  def options = HashWithIndifferentAccess.new

  def read
    options[:name]
    options.fetch(:name)
    missing_model
  end

  def duration_seconds = 5.minutes.to_i

  def duration_ago = 5.minutes.ago

  def title = I18n.t(:title)

  def localized = I18n.with_locale(:ja) { I18n.t(:title) }

  def rails_config = Rails.configuration

  def rails_cache = Rails.cache

  def rails_logger = Rails.logger

  def custom_config = Rails.configuration.x

  def cached = Rails.cache.fetch("key")

  def delete_cached = Rails.cache.delete("key")
end
"#,
    )
    .expect("failed to write model");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic should be JSON"))
        .collect();
    let method_names: Vec<String> = diagnostics
        .iter()
        .map(|diagnostic| {
            diagnostic["method_name"]
                .as_str()
                .expect("diagnostic should include method_name")
                .to_string()
        })
        .collect();
    assert!(
        method_names.contains(&"missing_runtime".to_string())
            && method_names.contains(&"missing_model".to_string()),
        "real missing methods should still be reported: {stdout}"
    );
    assert!(
        !method_names.contains(&"[]".to_string())
            && !method_names.contains(&"fetch".to_string())
            && !method_names.contains(&"to_i".to_string())
            && !method_names.contains(&"ago".to_string())
            && !method_names.contains(&"t".to_string())
            && !method_names.contains(&"with_locale".to_string())
            && !method_names.contains(&"configuration".to_string())
            && !method_names.contains(&"cache".to_string())
            && !method_names.contains(&"logger".to_string())
            && !method_names.contains(&"x".to_string())
            && !method_names.contains(&"delete".to_string())
            && !method_names.contains(&"request".to_string())
            && !method_names.contains(&"flash".to_string())
            && !method_names.contains(&"session".to_string())
            && !method_names.contains(&"respond_to".to_string()),
        "Rails hash-like, duration, I18n, singleton, and controller helper methods should not be reported as missing: {stdout}"
    );
}

#[test]
fn nonexistent_path_still_completes() {
    let output = tyda_bin()
        .arg("/tmp/tyda-nonexistent-path-xyz")
        .output()
        .expect("failed to run");
    assert!(output.status.success());
}

#[test]
fn help_flag() {
    let output = tyda_bin().arg("--help").output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--verbose"), "help should list --verbose");
    assert!(stdout.contains("--debug"), "help should list --debug");
    assert!(
        stdout.contains("--diagnostics"),
        "help should list --diagnostics"
    );
    assert!(
        stdout.contains("--capability-matrix"),
        "help should list --capability-matrix"
    );
    assert!(stdout.contains("--lsp"), "help should list --lsp");
}

#[test]
fn capability_matrix_flag_prints_matrix() {
    let output = tyda_bin()
        .arg("--capability-matrix")
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("# Capability Matrix"),
        "expected capability matrix output, got: {stdout}"
    );
    assert!(
        stdout.contains("Ruby source inference"),
        "expected a capability row, got: {stdout}"
    );
}

#[test]
fn positional_plus_kwarg_forwarding_recursion_terminates() {
    // Regression test: analyzing a class where three methods forward a
    // keyword argument alongside a positional arg and the last method
    // recursively instantiates the class used to hang indefinitely because
    // `resolve_keyword_param_type` spawned a fresh recursion guard on each
    // entry, defeating the visiting-set cycle detection in
    // `resolve_method_params_with_caller_context`.
    const RECURSIVE_KWARG_FORWARD: &str = "class H\n  def a(x, nested: false)\n    b(x, nested:)\n  end\n  def b(x, nested: false)\n    c(x, nested:)\n  end\n  def c(x, nested: false)\n    H.new.a(x, nested: true)\n  end\nend\n";
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("recursion.rb");
    fs::write(&rb_file, RECURSIVE_KWARG_FORWARD).expect("failed to write");

    // Wall-clock cap: pre-fix, this ran for hours. A healthy run finishes
    // in under 100ms; 5s is orders of magnitude over that while still
    // detecting a hang reliably.
    let start = std::time::Instant::now();
    let output = tyda_bin()
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "tyda hung on recursive kwarg forwarding: took {elapsed:?}"
    );
    assert!(output.status.success());
}

#[test]
fn dsl_flag_can_disable_auto_detected_collector() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("a.rb");
    fs::write(&rb_file, AASM_RB).expect("failed to write");

    let auto_output = tyda_bin()
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(auto_output.status.success());
    let auto_stdout = String::from_utf8_lossy(&auto_output.stdout);
    assert!(
        auto_stdout.contains("def draft?"),
        "auto detection should enable AASM collector: {auto_stdout}"
    );

    let disabled_output = tyda_bin()
        .arg("--dsl=-aasm")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(disabled_output.status.success());
    let disabled_stdout = String::from_utf8_lossy(&disabled_output.stdout);
    assert!(
        !disabled_stdout.contains("def draft?"),
        "--dsl -aasm should disable AASM collector: {disabled_stdout}"
    );
}

#[test]
fn known_issue_form_helper_in_a_helper_module_a_controller_includes_is_missing() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("failed to write Gemfile");
    fs::create_dir_all(dir.path().join("app/helpers")).expect("failed to create dir");
    fs::create_dir_all(dir.path().join("app/controllers")).expect("failed to create dir");
    fs::write(
        dir.path().join("app/helpers/queries_helper.rb"),
        concat!(
            "module QueriesHelper\n",
            "  def box = content_tag(:div, \"x\")\n",
            "  def hidden = hidden_field_tag(\"f[]\", 1)\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("app/controllers/queries_controller.rb"),
        concat!(
            "class QueriesController < ActionController::Base\n",
            "  include QueriesHelper\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("content_tag"), "{stdout}");
    // Known issue: Rails mixes every helper module into the view, where
    // `ActionView::Helpers::FormTagHelper#hidden_field_tag` exists. Tyda knows only some view
    // helpers, so the others are reported once a controller includes the module.
    assert!(
        stdout.contains("QueriesHelper#hidden_field_tag"),
        "known issue fixed; drop this check and assert no diagnostics: {stdout}"
    );
}

#[test]
fn diagnostics_flag_skips_missing_methods_on_undefined_constants() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("undef.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  def bare = bogus_local_helper\n", // A is known -> flagged
            "  def chained = Foo.new.f\n",       // Foo is undefined -> must NOT flag `f`
            "end\n",
            "class Empty\n",
            "end\n",
            "Empty.new.missing\n", // declared (empty) class -> still flagged
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let messages: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "missing_method")
        .filter_map(|d| d["message"].as_str().map(str::to_string))
        .collect();

    // The real problem is the undefined constant `Foo`, not the method `f` —
    // don't claim `f` is missing on a class we don't know.
    assert!(
        !messages.iter().any(|m| m.contains("`f`")),
        "method on an undefined constant must not be flagged: {messages:?}"
    );
    // A missing method on a *known* class (user-defined, even empty) is flagged.
    assert!(
        messages.iter().any(|m| m.contains("bogus_local_helper")),
        "missing method on a known class should be flagged: {messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("`missing`")),
        "missing method on a declared empty class should be flagged: {messages:?}"
    );
}

// A class whose full ancestor chain is known (only `Object` above it) must keep
// reporting a typo'd call. This is the true-positive guard: gating must not mute
// missing-method detection on receivers whose method surface is fully knowable.
#[test]
fn diagnostics_flag_reports_typo_on_fully_known_class() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("known.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  def identity = object_id\n",
            "  def run = definitly_a_typo\n", // A's ancestors are all known -> flag
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let messages: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "missing_method")
        .filter_map(|d| d["message"].as_str().map(str::to_string))
        .collect();
    assert!(
        messages.iter().any(|m| m.contains("definitly_a_typo")),
        "typo on a fully-known class must still be reported: {messages:?}"
    );
}

// When a receiver's ancestor chain has an unresolvable edge, the method surface
// is unknowable, so a missing-method diagnostic would be a guess, not a proven
// "No". These three shapes must stay silent.
#[test]
fn diagnostics_flag_gates_missing_method_on_incomplete_ancestors() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");

    // (1) Unresolved mixin edge: `include UnknownMixin` (never declared).
    let mixin_file = dir.path().join("mixin.rb");
    fs::write(
        &mixin_file,
        concat!(
            "class Host\n",
            "  include UnknownMixin\n",
            "  def run = maybe_from_mixin\n",
            "end\n",
        ),
    )
    .expect("failed to write mixin file");

    // (2) `instance_eval`-style block where `self` degrades to bare `Object`:
    // the DSL block receiver is unknown, so a bare call must not be flagged.
    let block_file = dir.path().join("block.rb");
    fs::write(
        &block_file,
        concat!("Thing.configure do\n", "  config.setting = 1\n", "end\n"),
    )
    .expect("failed to write block file");

    for (label, file) in [("mixin", &mixin_file), ("block", &block_file)] {
        let output = tyda_bin()
            .arg("--diagnostics")
            .arg(file.to_str().unwrap())
            .output()
            .expect("failed to run");
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        let missing: Vec<&str> = stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|d| d["code"] == "missing_method")
            .filter_map(|d| d["method_name"].as_str().map(|_| ""))
            .collect();
        assert!(
            missing.is_empty(),
            "{label}: missing_method must be gated when ancestors are incomplete: {stdout}"
        );
    }
}

// In a Sorbet project (`sorbet/rbi/` present) a framework-base subclass owes
// part of its method surface to generated RBI (tapioca dsl: schema attributes,
// scopes). When no declaration-backed methods were merged for the receiver,
// that surface cannot be proven, so a missing method stays Unknown and must
// not be reported. Without the RBI source
// (see diagnostics_flag_suppresses_class_body_dsl_noise) the code is the whole
// surface, and with the receiver's dsl RBI merged
// (see diagnostics_flag_reports_typo_on_rbi_modeled_framework_subclass) the
// surface is provable again — real typos keep being reported in both.
#[test]
fn diagnostics_flag_gates_framework_base_subclass_in_sorbet_project() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rbi_dir = dir.path().join("sorbet").join("rbi");
    fs::create_dir_all(&rbi_dir).expect("failed to create rbi dir");
    fs::write(rbi_dir.join("shim.rbi"), "class SomeShim\nend\n").expect("failed to write rbi");
    let rb_file = dir.path().join("model.rb");
    fs::write(
        &rb_file,
        concat!(
            "class Item < ApplicationRecord\n",
            "  def summary = created_at_label\n",
            "end\n",
        ),
    )
    .expect("failed to write model file");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("missing_method"),
        "framework-base subclass surface is unknowable with generated RBI present, must gate: {stdout}"
    );
}

// Generated declarations compose with the source definition: a Ruby-defined
// model whose tapioca dsl RBI is present resolves the generated methods (no
// FP) and its surface becomes provable, so a real typo is reported again.
#[test]
fn diagnostics_flag_reports_typo_on_rbi_modeled_framework_subclass() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let dsl_dir = dir.path().join("sorbet").join("rbi").join("dsl");
    fs::create_dir_all(&dsl_dir).expect("failed to create dsl dir");
    fs::write(
        dsl_dir.join("item.rbi"),
        concat!(
            "class Item\n",
            "  sig { returns(Integer) }\n",
            "  def person_id; end\n",
            "end\n",
        ),
    )
    .expect("failed to write dsl rbi");
    let rb_file = dir.path().join("model.rb");
    fs::write(
        &rb_file,
        concat!(
            "class Item < ApplicationRecord\n",
            "  def summary = person_id\n",
            "  def oops = person_id_typo_xyz\n",
            "end\n",
        ),
    )
    .expect("failed to write model file");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("person_id\""),
        "dsl RBI method must resolve on the source-defined model: {stdout}"
    );
    assert!(
        stdout.contains("person_id_typo_xyz"),
        "a modeled surface must keep reporting real typos: {stdout}"
    );
}

// An association scope lambda (`has_many :x, -> { scope }, class_name: 'Y'`) is
// instance_exec'd on the target class's relation at runtime, so a bare call in
// the lambda resolves against the target class, not the declaring class. With
// generated RBI making both classes' surfaces provable, the target's scope
// resolves (no FP) while a genuinely undefined name is still reported — on the
// target class, matching the runtime self.
#[test]
fn diagnostics_flag_resolves_association_scope_lambda_on_target_class() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let dsl_dir = dir.path().join("sorbet").join("rbi").join("dsl");
    fs::create_dir_all(&dsl_dir).expect("failed to create dsl dir");
    fs::write(
        dsl_dir.join("models.rbi"),
        concat!(
            "class ShopUser\n",
            "  sig { returns(Integer) }\n",
            "  def person_id; end\n",
            "end\n",
            "class Membership\n",
            "  sig { returns(Membership) }\n",
            "  def self.owner_shared(pid); end\n",
            "end\n",
        ),
    )
    .expect("failed to write dsl rbi");
    let rb_file = dir.path().join("model.rb");
    fs::write(
        &rb_file,
        concat!(
            "class ShopUser < ApplicationRecord\n",
            "  has_many :shared, ->(u) { owner_shared(u.person_id) }, class_name: 'Membership'\n",
            "  has_many :bogus, -> { totally_undefined_scope }, class_name: 'Membership'\n",
            "end\n",
            "class Membership < ApplicationRecord\n",
            "end\n",
        ),
    )
    .expect("failed to write model file");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("owner_shared"),
        "target-class scope must resolve inside the association scope lambda: {stdout}"
    );
    // A truly undefined name is reported against the target class (runtime self),
    // never against the declaring `ShopUser`.
    assert!(
        !stdout.contains("not found for `ShopUser`"),
        "the declaring class must not be the receiver for scope-lambda bare calls: {stdout}"
    );
}

// Many files referencing the same external RBI class share one built shape, yet
// each file's diagnostics must be identical to analyzing it in isolation and
// stable across runs. Guards the shared external-closure layer: a fully-known
// external class flags typos, its declared methods resolve, and the batch is
// deterministic regardless of the merge-sharing order.
#[test]
fn diagnostics_shared_external_rbi_shape_is_stable_across_many_files() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rbi_dir = dir.path().join("sorbet").join("rbi");
    fs::create_dir_all(&rbi_dir).expect("failed to create rbi dir");
    // A fully-defined external class (no generated-DSL ancestor), so typos on
    // it are reported while its declared methods resolve.
    fs::write(
        rbi_dir.join("widget.rbi"),
        concat!(
            "class Widget\n",
            "  sig { returns(String) }\n",
            "  def render; end\n",
            "  sig { returns(Integer) }\n",
            "  def width; end\n",
            "end\n",
        ),
    )
    .expect("failed to write rbi");

    let app_dir = dir.path().join("app");
    fs::create_dir_all(&app_dir).expect("failed to create app dir");
    const FILE_COUNT: usize = 12;
    let files: Vec<std::path::PathBuf> = (0..FILE_COUNT)
        .map(|i| {
            let path = app_dir.join(format!("use_{i}.rb"));
            fs::write(
                &path,
                format!(
                    concat!(
                        "class Use{i}\n",
                        "  def ok\n",
                        "    w = Widget.new\n",
                        "    w.render\n", // declared -> no diagnostic
                        "    w.width\n",  // declared -> no diagnostic
                        "  end\n",
                        "  def bad\n",
                        "    Widget.new.no_such_widget_method\n", // typo -> flagged
                        "  end\n",
                        "end\n",
                    ),
                    i = i
                ),
            )
            .expect("failed to write app file");
            path
        })
        .collect();

    let run = || {
        let mut cmd = tyda_bin();
        cmd.arg("--diagnostics");
        for file in &files {
            cmd.arg(file.to_str().unwrap());
        }
        let output = cmd.output().expect("failed to run");
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    let first = run();
    let second = run();
    assert_eq!(
        first, second,
        "batch output must be deterministic across runs"
    );

    let diags: Vec<serde_json::Value> = first
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    // Exactly one missing-method diagnostic per file (the typo), and none for
    // the declared `render` / `width` calls resolved through the shared shape.
    let missing: Vec<&serde_json::Value> = diags
        .iter()
        .filter(|d| d["code"] == "missing_method")
        .collect();
    assert_eq!(
        missing.len(),
        FILE_COUNT,
        "each file reports its own typo, declared methods resolve: {first}"
    );
    assert!(
        missing
            .iter()
            .all(|d| d["method_name"] == "no_such_widget_method"),
        "only the typo is flagged: {first}"
    );
}

#[test]
fn diagnostics_flag_reports_unresolved_constant_receiver() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("const.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  def chained = Foo.new.f\n", // Foo undefined -> flag Foo, NOT f
            "  def known = String.new\n",  // String is stdlib -> no flag
            "  def later = Bar.new\n",     // Bar defined below (forward ref) -> no flag
            "  def env = ENV.fetch(\"X\")\n", // ENV is a builtin special -> no flag
            "  def gc = GC.stat\n",        // GC is a builtin special -> no flag
            "end\n",
            "class Bar\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diags: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .collect();

    // `f` must NOT be flagged as a missing method (the constant is the problem).
    assert!(
        !diags.iter().any(|d| d["code"] == "missing_method"
            && d["message"].as_str().unwrap_or("").contains("`f`")),
        "method on an undefined constant must not be flagged: {diags:?}"
    );

    let constants: Vec<&serde_json::Value> = diags
        .iter()
        .filter(|d| d["code"] == "unresolved_constant")
        .collect();
    // Exactly one: `Foo`. `String` (stdlib) and `Bar` (declared below) are known.
    assert_eq!(constants.len(), 1, "only `Foo` is unresolved: {diags:?}");
    let foo = constants[0];
    assert_eq!(foo["severity"], "information");
    assert_eq!(foo["line"], 2);
    assert!(
        foo["message"].as_str().unwrap_or("").contains("Foo"),
        "message should name the constant: {foo:?}"
    );
}

// Default gems bundled with Ruby whose rbs gem doesn't ship RBS (irb / reline, etc.)
// are always present in the runtime environment, so we don't report `unresolved_constant`
// for them. A genuinely undefined constant (Foo) is still reported.
#[test]
fn diagnostics_suppress_unresolved_constant_for_rbs_unshipped_default_gems() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    // Rails project detection loads known namespaces into the registry (existing suppression path).
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("write Gemfile");
    let rb_file = dir.path().join("irb_conf.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  def a = IRB.conf[:SAVE_HISTORY]\n", // irb: RBS not shipped but bundled -> no flag
            "  def b = Reline.readline(\"> \")\n", // reline: same as above -> no flag
            "  def c = Foo.new\n",                 // genuinely undefined -> flag
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let constants: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "unresolved_constant")
        .collect();
    assert_eq!(
        constants.len(),
        1,
        "only `Foo` is unresolved: {constants:?}"
    );
    assert!(
        constants[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("Foo"),
        "message should name the constant: {constants:?}"
    );
}

// A bare constant inside a class whose superclass is unresolved might be
// inherited through that ancestor, so it must not be flagged as undefined.
// A bare constant inside a fully-known scope is still flagged.
#[test]
fn diagnostics_flag_gates_unresolved_constant_on_incomplete_scope() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");

    // Enclosing class has an unresolvable superclass -> bare constant gated.
    let gated = dir.path().join("gated.rb");
    fs::write(
        &gated,
        "class Parent < UnknownBase\n  def run = SomeConst.new\nend\n",
    )
    .expect("failed to write gated");

    // Enclosing class's chain is fully known -> bare constant still flagged.
    let flagged = dir.path().join("flagged.rb");
    fs::write(&flagged, "class Plain\n  def run = MissingConst.new\nend\n")
        .expect("failed to write flagged");

    let gated_out = diagnostics_for_target(&gated);
    assert!(
        !gated_out
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .any(|d| d["code"] == "unresolved_constant"),
        "constant under an unresolved superclass must not be flagged: {gated_out}"
    );

    let flagged_out = diagnostics_for_target(&flagged);
    assert!(
        flagged_out
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .any(|d| d["code"] == "unresolved_constant"
                && d["message"].as_str().unwrap_or("").contains("MissingConst")),
        "constant in a fully-known scope must still be flagged: {flagged_out}"
    );
}

// Constant references on a dynamic self / variable receiver (`self::CONST` /
// `self.class::CONST` / a variable receiver) have a flow-dependent, indeterminate
// owner, so we don't report `unresolved_constant` for them. A genuinely undefined
// constant with a static owner is still reported as before.
#[test]
fn diagnostics_suppress_unresolved_constant_dynamic_receiver() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("dynamic.rb");
    fs::write(
        &rb_file,
        concat!(
            "module Attrs\n",
            "  module ClassMethods\n",
            "    def a = self::ACCESSIBLE_ATTRIBUTES.include?(:x)\n", // self:: -> suppressed
            "    def b = self.class::ACCESSIBLE_ATTRIBUTES.include?(:x)\n", // self.class:: -> suppressed
            "  end\n",
            "end\n",
            "class Loader\n",
            "  def build(klass) = klass::CONFIG.fetch(:x)\n", // untyped variable -> suppressed
            "  def bad = RealUndefinedConst.new\n",           // static owner -> reported
            "end\n",
        ),
    )
    .expect("failed to write");

    let stdout = diagnostics_for_target(&rb_file);
    let constants: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|d| d["code"] == "unresolved_constant")
        .collect();
    // The 3 dynamic-owner cases are suppressed; only the static `RealUndefinedConst` remains.
    assert_eq!(
        constants.len(),
        1,
        "only the static-owner undefined constant is reported: {stdout}"
    );
    assert!(
        constants[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("RealUndefinedConst"),
        "the reported constant is the static-owner one: {constants:?}"
    );
}

// A variable receiver whose owner is statically resolved to a single concrete class
// (an annotated `singleton(Foo)` param / a narrowed local) plugs into normal resolution
// as `Foo::CONST`. It's reported only if genuinely undefined on the resolved owner.
#[test]
fn diagnostics_resolve_unresolved_constant_static_singleton_receiver() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("resolve.rb");
    fs::write(
        &rb_file,
        concat!(
            "class Foo\n",
            "  CONFIG = { a: 1 }\n",
            "end\n",
            "class Loader\n",
            "  #: (singleton(Foo)) -> untyped\n",
            "  def good(klass) = klass::CONFIG.fetch(:a)\n", // Foo::CONFIG exists -> no report
            "  #: (singleton(Foo)) -> untyped\n",
            "  def bad(klass) = klass::MISSING.fetch(:a)\n", // Foo::MISSING is undefined -> report
            "  def narrowed\n",
            "    klass = Foo\n",
            "    klass::CONFIG.fetch(:a)\n", // already narrowed -> no report
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let stdout = diagnostics_for_target(&rb_file);
    let constants: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|d| d["code"] == "unresolved_constant")
        .collect();
    assert_eq!(
        constants.len(),
        1,
        "only the resolved-owner missing constant is reported: {stdout}"
    );
    assert!(
        constants[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("Foo::MISSING"),
        "dynamic owner resolved to the concrete class `Foo`: {constants:?}"
    );
}

// `--debug --diagnostics` reports per-reason gating suppression counts on
// stderr, used to measure the gating effect and catch over-silencing.
#[test]
fn diagnostics_debug_reports_gating_suppression_counts() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    // Object-receiver suppression: `self` degrades to bare Object in a block.
    let block = dir.path().join("block.rb");
    fs::write(&block, "Thing.configure do\n  config.x = 1\nend\n").expect("write block");
    // Incomplete-ancestors suppression: unresolved mixin edge.
    let mixin = dir.path().join("mixin.rb");
    fs::write(
        &mixin,
        "class Host\n  include UnknownMixin\n  def run = maybe\nend\n",
    )
    .expect("write mixin");

    let output = tyda_bin()
        .arg("--debug")
        .arg("--diagnostics")
        .arg(block.to_str().unwrap())
        .arg(mixin.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("DEBUG gating_suppressed reason=object_receiver count="),
        "debug output should report object_receiver suppression count: {stderr}"
    );
    assert!(
        stderr.contains("DEBUG gating_suppressed reason=incomplete_ancestors count="),
        "debug output should report incomplete_ancestors suppression count: {stderr}"
    );
}

/// Run `--diagnostics` on `rb_file` and return only argument-type-mismatch
/// diagnostics, parsed as JSON.
fn argument_type_mismatches(rb_file: &std::path::Path) -> Vec<serde_json::Value> {
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "argument_type_mismatch")
        .collect()
}

#[test]
fn union_receiver_diagnostics_check_methods_arguments_and_arity() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("union_receiver.rb");
    fs::write(
        &rb_file,
        concat!(
            "def foo\n",
            "  if rand > 0.5\n",
            "    1\n",
            "  else\n",
            "    \"string\"\n",
            "  end\n",
            "end\n",
            "\n",
            "x = foo\n",
            "x + 42\n",
            "x + \"str\"\n",
            "x == 1\n",
            "if x.is_a?(Integer)\n",
            "  x + 42\n",
            "else\n",
            "  x + \"str\"\n",
            "end\n",
            "#: (Integer | String) -> void\n",
            "def check_union_argument(value)\n",
            "  value + 42\n",
            "end\n",
            "\n",
            "class HasName\n",
            "  #: () -> String\n",
            "  def name = \"ok\"\n",
            "end\n",
            "class NoName; end\n",
            "def maybe_name\n",
            "  if rand > 0.5\n",
            "    HasName.new\n",
            "  else\n",
            "    NoName.new\n",
            "  end\n",
            "end\n",
            "maybe_name.name\n",
            "\n",
            "def maybe_nullable_name\n",
            "  if rand > 0.5\n",
            "    HasName.new\n",
            "  else\n",
            "    nil\n",
            "  end\n",
            "end\n",
            "maybe_nullable_name&.name\n",
            "\n",
            "class OneArgument\n",
            "  #: (Integer) -> void\n",
            "  def run(value); end\n",
            "end\n",
            "class TwoArguments\n",
            "  #: (Integer, Integer) -> void\n",
            "  def run(first, second); end\n",
            "end\n",
            "def choose_runner\n",
            "  if rand > 0.5\n",
            "    OneArgument.new\n",
            "  else\n",
            "    TwoArguments.new\n",
            "  end\n",
            "end\n",
            "choose_runner.run(1)\n",
            "#: (OneArgument | TwoArguments) -> void\n",
            "def check_union_arity(runner)\n",
            "  runner.run(1)\n",
            "end\n",
        ),
    )
    .expect("write union receiver source");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();

    let argument_mismatches: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["code"] == "argument_type_mismatch")
        .collect();
    assert_eq!(
        argument_mismatches.len(),
        3,
        "only unguarded operator calls with an incompatible union member should be reported: {diagnostics:?}"
    );
    assert!(
        argument_mismatches
            .iter()
            .all(|diagnostic| diagnostic["severity"] == "error")
    );
    let argument_messages: Vec<&str> = argument_mismatches
        .iter()
        .map(|diagnostic| diagnostic["message"].as_str().unwrap())
        .collect();
    assert!(
        argument_messages.iter().any(|message| {
            message.contains("union member `String`") && message.contains("got `42`")
        }),
        "String branch mismatch: {argument_messages:?}"
    );
    assert!(
        argument_messages.iter().any(|message| {
            message.contains("union member `Integer`") && message.contains("got `\"str\"`")
        }),
        "Integer branch mismatch: {argument_messages:?}"
    );

    let missing_methods: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["code"] == "missing_method")
        .collect();
    assert_eq!(
        missing_methods.len(),
        1,
        "unexpected missing methods: {diagnostics:?}"
    );
    assert_eq!(missing_methods[0]["severity"], "warning");
    assert!(
        missing_methods[0]["message"]
            .as_str()
            .unwrap()
            .contains("NoName")
    );

    let arity_mismatches: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["code"] == "arity_mismatch")
        .collect();
    assert_eq!(
        arity_mismatches.len(),
        2,
        "unexpected arity mismatches: {diagnostics:?}"
    );
    assert_eq!(arity_mismatches[0]["severity"], "error");
    assert!(arity_mismatches.iter().all(|diagnostic| {
        diagnostic["message"]
            .as_str()
            .unwrap()
            .contains("TwoArguments")
    }));
}

fn return_type_mismatches(rb_file: &std::path::Path) -> Vec<serde_json::Value> {
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|diagnostic| diagnostic["code"] == "return_type_mismatch")
        .collect()
}

#[test]
fn diagnostics_flag_checks_declared_method_return_types() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("returns.rb");
    fs::write(
        &rb_file,
        concat!(
            "class ReturnContracts\n",
            "  #: (Integer) -> String\n",
            "  def inline(x) = 1\n",
            "  #: (untyped) -> (String | Integer)\n",
            "  def union(x) = 1\n",
            "  # @rbs () -> String\n",
            "  def rbs_comment = 1\n",
            "  #: (untyped) -> String\n",
            "  def branch(x)\n",
            "    if x\n",
            "      'ok'\n",
            "    else\n",
            "      1\n",
            "    end\n",
            "  end\n",
            "  #: () -> String\n",
            "  def break_value\n",
            "    while true\n",
            "      break 1\n",
            "    end\n",
            "  end\n",
            "  #: (untyped) -> String\n",
            "  def early_return(x)\n",
            "    return 'ok' if x\n",
            "    1\n",
            "  end\n",
            "  #: () -> String\n",
            "  def unreachable\n",
            "    return 'ok'\n",
            "    1\n",
            "  end\n",
            "  #: () -> String\n",
            "  def dynamic = Object.new.not_a_known_method\n",
            "  #: () -> String\n",
            "  def never = raise 'stop'\n",
            "  #: () -> bot\n",
            "  def bot_contract = 1\n",
            "end\n",
        ),
    )
    .expect("write source");

    let mismatches = return_type_mismatches(&rb_file);
    let methods: Vec<&str> = mismatches
        .iter()
        .map(|diagnostic| diagnostic["method_name"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        [
            "inline",
            "rbs_comment",
            "branch",
            "break_value",
            "early_return",
            "bot_contract"
        ]
    );
    for diagnostic in &mismatches[..5] {
        assert_eq!(diagnostic["severity"], "error");
        assert_eq!(diagnostic["expected_type"], "String");
    }
    assert_eq!(mismatches[5]["severity"], "error");
    assert_eq!(mismatches[0]["actual_type"], "1");
    assert!(mismatches[2]["actual_type"].as_str().unwrap().contains('1'));
    assert!(mismatches[3]["actual_type"].as_str().unwrap().contains('1'));
    assert!(mismatches[4]["actual_type"].as_str().unwrap().contains('1'));
    assert_eq!(mismatches[5]["expected_type"], "bot");
    assert_eq!(mismatches[5]["actual_type"], "1");
}

#[test]
fn diagnostics_flag_checks_sorbet_sig_return_type() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(dir.path().join("sorbet")).expect("failed to create sorbet dir");
    fs::write(dir.path().join("sorbet").join("config"), ".\n").expect("write config");
    let rb_file = dir.path().join("sig_returns.rb");
    fs::write(
        &rb_file,
        "class ReturnContracts\n  extend T::Sig\n  sig { returns(String) }\n  def sorbet = 1\nend\n",
    )
    .expect("write source");

    let mismatches = return_type_mismatches(&rb_file);
    assert_eq!(
        mismatches.len(),
        1,
        "sig mismatch should be reported: {mismatches:?}"
    );
    assert_eq!(mismatches[0]["method_name"], "sorbet");
    assert_eq!(mismatches[0]["expected_type"], "String");
    assert_eq!(mismatches[0]["actual_type"], "1");
}

#[test]
fn diagnostics_flag_checks_rbs_file_method_return_types() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(dir.path().join("sig")).expect("failed to create sig dir");
    fs::write(
        dir.path().join("sig").join("return_contract.rbs"),
        "class ExternalReturn\n  def foo: (Integer) -> String\nend\n",
    )
    .expect("write RBS");
    let rb_file = dir.path().join("app.rb");
    fs::write(&rb_file, "class ExternalReturn\n  def foo(x) = 1\nend\n").expect("write source");

    let mismatches = return_type_mismatches(&rb_file);
    assert_eq!(
        mismatches.len(),
        1,
        "RBS mismatch should be reported: {mismatches:?}"
    );
    assert_eq!(mismatches[0]["method_name"], "foo");
    assert_eq!(mismatches[0]["expected_type"], "String");
    assert_eq!(mismatches[0]["actual_type"], "1");
}

#[test]
fn argument_type_mismatch_respects_truthy_ivar_guards() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("truthy_ivar_argument.rb");
    fs::write(
        &rb_file,
        concat!(
            "class IvarArgumentGuard\n",
            "  #: (String) -> void\n",
            "  def consume(value); end\n",
            "  def initialize\n",
            "    @value = nil\n",
            "  end\n",
            "  def guarded\n",
            "    if @value\n",
            "      consume(@value)\n",
            "      :done\n",
            "    end\n",
            "  end\n",
            "  def invalid\n",
            "    consume(nil)\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let mismatches = argument_type_mismatches(&rb_file);
    assert_eq!(
        mismatches.len(),
        1,
        "only an explicit nil argument should be reported: {mismatches:?}"
    );
    assert_eq!(mismatches[0]["line"], 14);
    assert_eq!(mismatches[0]["actual_type"], "nil");
}

#[test]
fn experimental_arity_check_is_off_by_default_and_on_with_env() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("arity.rb");
    fs::write(
        &rb_file,
        "#: (Integer, Integer) -> Integer\ndef add(a, b)\n  a + b\nend\n\n#: (name: String) -> String\ndef greet(name:)\n  name\nend\n\nadd(1)\nadd(1, 2, 3)\nadd(1, 2)\ngreet\ngreet(name: \"x\")\n",
    )
    .expect("failed to write");

    // The experimental check is off by default (no env var set).
    let off = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(off.status.success());
    let off_stdout = String::from_utf8_lossy(&off.stdout);
    assert!(
        !off_stdout.contains("arity_mismatch"),
        "arity check must be off by default: {off_stdout}"
    );

    // Setting the env var turns on arity reporting.
    let on = tyda_bin()
        .env("TYDA_EXPERIMENTAL_CHECKS", "1")
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(on.status.success());
    let on_stdout = String::from_utf8_lossy(&on.stdout);
    let arity: Vec<serde_json::Value> = on_stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "arity_mismatch")
        .collect();
    // 3 cases: add(1) too few / add(1,2,3) too many / greet missing required keyword.
    // add(1,2) and greet(name:) are correct, so they don't trigger a diagnostic.
    assert_eq!(arity.len(), 3, "expected 3 arity diagnostics: {arity:?}");
    let messages: Vec<String> = arity
        .iter()
        .map(|d| d["message"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(
        messages.iter().any(|m| m.contains("given 1, expected 2")),
        "too few: {messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("given 3, expected 2")),
        "too many: {messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.contains("missing keyword: :name")),
        "missing keyword: {messages:?}"
    );
}

#[test]
fn diagnostics_warns_on_missing_literal_record_key() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("record_key.rb");
    fs::write(
        &rb_file,
        concat!(
            "class C\n",
            "  def foo = { a: 1, b: \"x\" }\n",
            "  def empty = {}\n",
            "end\n\n",
            "C.new.foo[:a]\n",
            "C.new.foo[:c]\n",
            "C.new.empty[:c]\n",
            "result = { status: :completed, count: 0 }\n",
            "if result[:status] == :timeout\n",
            "  result[:continue_from]\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic JSON"))
        .filter(|diagnostic| diagnostic["code"] == "missing_record_key")
        .collect();

    assert_eq!(
        diagnostics.len(),
        1,
        "expected only the absent key on a non-empty reachable record: {stdout}"
    );
    assert_eq!(diagnostics[0]["severity"], "warning");
    assert_eq!(diagnostics[0]["line"], 7);
    assert!(diagnostics[0]["message"].as_str().unwrap().contains(":c"));
}

#[test]
fn missing_record_key_is_unknown_inside_callback_for_passed_record() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("record_key_callback.rb");
    fs::write(
        &rb_file,
        concat!(
            "class Wrapper\n",
            "  def call(record) = yield\n",
            "  def call_keyword(record:) = yield\n",
            "end\n",
            "\n",
            "record = { error: \"failed\" }\n",
            "keyword_record = { error: \"failed\" }\n",
            "other = { error: \"failed\" }\n",
            "Wrapper.new.call_keyword(record: keyword_record) { keyword_record[:issue] }\n",
            "Wrapper.new.call(record) { record[:issue] }\n",
            "Wrapper.new.call(record) { other[:issue] }\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic JSON"))
        .filter(|diagnostic| diagnostic["code"] == "missing_record_key")
        .collect();

    assert_eq!(diagnostics.len(), 1, "{stdout}");
    assert_eq!(diagnostics[0]["line"], 11);
}

#[test]
fn missing_record_key_requires_all_receiver_shapes_to_lack_the_key() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("record_key_union.rb");
    fs::write(
        &rb_file,
        concat!(
            "class C\n",
            "  def response(flag)\n",
            "    if flag\n",
            "      { issue: 1 }\n",
            "    else\n",
            "      { error: \"failed\" }\n",
            "    end\n",
            "  end\n",
            "  def issue(flag) = response(flag)[:issue]\n",
            "  def read(response) = response[:issue]\n",
            "end\n",
            "C.new.issue(true)\n",
            "C.new.read({ issue: 1 })\n",
            "C.new.read({ error: \"failed\" })\n",
            "C.new.response(true)[:missing]\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic JSON"))
        .filter(|diagnostic| diagnostic["code"] == "missing_record_key")
        .collect();

    assert_eq!(diagnostics.len(), 1, "{stdout}");
    assert_eq!(diagnostics[0]["line"], 15);
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap_or_default()
            .contains(":missing")
    );
}

#[test]
fn missing_record_key_stays_silent_for_unknown_hash_merge_candidates() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("record_key_open_merge.rb");
    fs::write(
        &rb_file,
        concat!(
            "class PluginBlockMap\n",
            "  def find_block(name)\n",
            "    definitions = { \"core\" => { label: :core } }.merge(MissingPluginRegistry.definitions)\n",
            "    if definitions.has_key?(name)\n",
            "      definitions[name].merge(name: name)\n",
            "    end\n",
            "  end\n",
            "  def partial(name)\n",
            "    if definition = find_block(name)\n",
            "      definition[:partial]\n",
            "    end\n",
            "  end\n",
            "end\n",
            "PluginBlockMap.new.partial(\"plugin\")\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("missing_record_key"),
        "an unknown hash-merge candidate may provide the key: {stdout}"
    );
}

#[test]
fn record_key_presence_guard_narrows_the_lookup_key() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("record_key_guard.rb");
    fs::write(
        &rb_file,
        concat!(
            "class C\n",
            "  SETTINGS = { allowed: :allowed_method }\n",
            "  def lookup(key)\n",
            "    if SETTINGS.include?(key)\n",
            "      public_send(SETTINGS[key])\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let codes: Vec<String> = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic JSON"))
        .map(|diagnostic| diagnostic["code"].as_str().unwrap_or_default().to_string())
        .collect();

    assert!(
        !codes.contains(&"argument_type_mismatch".to_string()),
        "guarded lookup should not pass nil to public_send: {stdout}"
    );
    assert!(
        !codes.contains(&"missing_record_key".to_string()),
        "guarded lookup should not report a possible absent key: {stdout}"
    );
}

#[test]
fn record_key_initialized_by_or_equals_is_present_afterward() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("record_key_write.rb");
    fs::write(
        &rb_file,
        concat!(
            "class C\n",
            "  def data = { left: [] }\n",
            "  def initialize_key\n",
            "    data[\"top\"] ||= []\n",
            "    data[\"top\"]\n",
            "  end\n",
            "  def missing_key\n",
            "    data[\"other\"]\n",
            "  end\n",
            "  def conditional_key(flag)\n",
            "    data[\"conditional\"] ||= [] if flag\n",
            "    data[\"conditional\"]\n",
            "  end\n",
            "end\n",
            "C.new.initialize_key\n",
            "C.new.missing_key\n",
            "C.new.conditional_key(true)\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic JSON"))
        .filter(|diagnostic| diagnostic["code"] == "missing_record_key")
        .collect();

    assert_eq!(
        diagnostics.len(),
        2,
        "expected the uninitialized keys but not the key initialized by ||=: {stdout}"
    );
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["message"]
            .as_str()
            .unwrap_or_default()
            .contains("other")
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["message"]
            .as_str()
            .unwrap_or_default()
            .contains("conditional")
    }));
}

#[test]
fn diagnostics_reports_source_constructor_arity_errors() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("constructor_arity.rb");
    fs::write(
        &rb_file,
        concat!(
            "class C1\n",
            "  def initialize(value)\n",
            "    @value = value\n",
            "  end\n",
            "end\n",
            "class C2\n",
            "  def initialize(value = nil)\n",
            "    @value = value\n",
            "  end\n",
            "end\n",
            "class CustomNew\n",
            "  def self.new = nil\n",
            "  def initialize(value) = @value = value\n",
            "end\n",
            "C1.new(\"x\")\n",
            "C1.new\n",
            "C1.new(\"x\", \"y\")\n",
            "C2.new\n",
            "CustomNew.new\n",
            "Position = Struct.new(:x, :y)\n",
            "Keywords = Struct.new(:x, :y, keyword_init: true)\n",
            "DataPoint = Data.define(:x, :y)\n",
            "class Reaction\n",
            "  Detail = Struct.new(:visible_users, :user_reaction) do\n",
            "    def initialize(visible_users: [], user_reaction: nil)\n",
            "      super\n",
            "    end\n",
            "  end\n",
            "end\n",
            "module Redmine\n",
            "  module Reaction\n",
            "    module Reactable\n",
            "      class_methods do\n",
            "        def call(objects)\n",
            "          details = {}\n",
            "          objects.each do |object|\n",
            "            object.reaction_detail = details.fetch(object.id) { ::Reaction::Detail.new }\n",
            "          end\n",
            "        end\n",
            "      end\n",
            "    end\n",
            "  end\n",
            "end\n",
            "def position_empty = Position.new\n",
            "def position_partial = Position.new(1)\n",
            "def position_full = Position.new(1, 2)\n",
            "def position_excessive = Position.new(1, 2, 3)\n",
            "def keywords_empty = Keywords.new\n",
            "def keywords_partial = Keywords.new(x: 1)\n",
            "def data_partial = DataPoint.new(x: 1)\n",
            "def reaction_detail = Reaction::Detail.new\n",
            "def forward(*args)\n",
            "  C1.new(*args)\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic JSON"))
        .filter(|diagnostic| diagnostic["code"] == "arity_mismatch")
        .collect();

    assert_eq!(
        diagnostics.len(),
        4,
        "expected C1 errors, one excessive Struct argument, and a missing Data keyword: {stdout}"
    );
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| diagnostic["severity"] == "error")
    );
    let messages: Vec<&str> = diagnostics
        .iter()
        .map(|diagnostic| diagnostic["message"].as_str().unwrap())
        .collect();
    assert!(
        messages
            .iter()
            .any(|message| message.contains("given 0, expected 1"))
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("given 2, expected 1"))
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("given 3, expected 0..2"))
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("missing keyword: :y"))
    );
}

#[test]
fn diagnostics_resolve_struct_initializer_from_another_target_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let definition_file = dir.path().join("reaction_detail.rb");
    let call_file = dir.path().join("reaction.rb");
    fs::write(
        &definition_file,
        concat!(
            "module Reaction\n",
            "  Detail = Struct.new(:visible_users, :user_reaction) do\n",
            "    def initialize(visible_users: [], user_reaction: nil)\n",
            "      super\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write Struct definition");
    fs::write(&call_file, "Reaction::Detail.new\n").expect("failed to write call");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(definition_file.to_str().unwrap())
        .arg(call_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("arity_mismatch"),
        "Struct keyword defaults should make the zero-argument call valid: {stdout}"
    );
}

#[test]
fn diagnostics_resolve_absolute_superclasses_for_constructor_arity() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("absolute_superclass.rb");
    fs::write(
        &rb_file,
        concat!(
            "class BaseService\n",
            "  def initialize(project, user = nil, params = {}) = nil\n",
            "end\n",
            "module Import\n",
            "  class BaseService\n",
            "    def initialize(client, user, params) = nil\n",
            "  end\n",
            "  module Github\n",
            "    class AbsoluteService < ::BaseService; end\n",
            "    class RelativeService < BaseService; end\n",
            "  end\n",
            "end\n",
            "Import::Github::AbsoluteService.new(Object.new, Object.new)\n",
            "Import::Github::RelativeService.new(Object.new, Object.new)\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic JSON"))
        .filter(|diagnostic| diagnostic["code"] == "arity_mismatch")
        .collect();

    assert_eq!(
        diagnostics.len(),
        1,
        "expected only relative lookup to fail: {stdout}"
    );
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap()
            .contains("given 2, expected 3")
    );
}

#[test]
fn union_member_missing_method_is_reported_by_standard_diagnostics() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("union_member.rb");
    fs::write(
        &rb_file,
        "class Corporation\n  #: () -> String\n  def name\n    \"x\"\n  end\nend\n\n#: (Corporation?) -> void\ndef process(corp)\n  corp.name\nend\n",
    )
    .expect("failed to write");

    let off = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(off.status.success());
    let off_stdout = String::from_utf8_lossy(&off.stdout);
    let diagnostics: Vec<serde_json::Value> = off_stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|diagnostic| diagnostic["code"] == "missing_method")
        .collect();
    assert_eq!(
        diagnostics.len(),
        1,
        "expected a missing-method diagnostic for the nil member: {off_stdout}"
    );
    assert_eq!(diagnostics[0]["severity"], "warning");
    let message = diagnostics[0]["message"].as_str().unwrap_or_default();
    assert!(message.contains("NilClass"), "message shape: {message}");
}

// The oj plugin gives `Oj` module functions their types only when the gem is declared. `Oj` is
// known only by name, so `Oj.load` never reaches the private `Kernel#load`, with or without the
// gem. `Oj.dump` shows the gate: `String` with the gem, unresolved without it.
#[test]
fn diagnostics_follow_oj_gem_declaration() {
    let source = concat!(
        "class Consumer\n",
        "  #: (Hash[String, untyped]) -> untyped\n",
        "  def consume(payload)\n",
        "    payload\n",
        "  end\n",
        "\n",
        "  #: (Integer) -> untyped\n",
        "  def count(size)\n",
        "    size\n",
        "  end\n",
        "\n",
        "  def run(raw)\n",
        "    consume(Oj.load(raw))\n",
        "  end\n",
        "\n",
        "  def emit(obj)\n",
        "    count(Oj.dump(obj))\n",
        "  end\n",
        "end\n",
    );

    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("Gemfile.lock"),
        "GEM\n  specs:\n    oj (3.16.1)\n\nDEPENDENCIES\n  oj\n",
    )
    .expect("write Gemfile.lock");
    let rb_file = dir.path().join("codec.rb");
    fs::write(&rb_file, source).expect("failed to write");
    let diags = argument_type_mismatches(&rb_file);
    assert_eq!(
        diags.len(),
        1,
        "with the gem only Oj.dump -> String is flagged: {diags:?}"
    );
    assert_eq!(diags[0]["method_name"], "count");
    assert_eq!(diags[0]["actual_type"], "String");

    let dir_no_gem = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file_no_gem = dir_no_gem.path().join("codec.rb");
    fs::write(&rb_file_no_gem, source).expect("failed to write");
    let diags_no_gem = argument_type_mismatches(&rb_file_no_gem);
    assert!(
        diags_no_gem.is_empty(),
        "without the gem the plugin stays off and Oj.load is not Kernel#load: {diags_no_gem:?}"
    );
}

#[test]
fn diagnostics_flag_reports_inline_rbs_argument_type_mismatch() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("inline.rb");
    fs::write(
        &rb_file,
        "class A\n  #: (String) -> Integer\n  def foo(s)\n    s.length\n  end\nend\n\na = A.new\na.foo(1)\na.foo(\"ok\")\n",
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert_eq!(
        diags.len(),
        1,
        "only the Integer argument should be flagged: {diags:?}"
    );
    let d = &diags[0];
    assert_eq!(d["severity"], "error");
    assert_eq!(d["line"], 9);
    assert_eq!(d["expected_type"], "String");
    assert_eq!(d["param_name"], "s");
    assert_eq!(d["method_name"], "foo");
}

// An unannotated literal default (`= :invalid` next to a `T.untyped` sig
// param) leaks into the resolved param type as a literal singleton. A single
// literal is not a constraint — any argument must pass without a mismatch.
#[test]
fn diagnostics_flag_ignores_literal_default_as_param_constraint() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(dir.path().join("sorbet")).expect("failed to create sorbet dir");
    fs::write(dir.path().join("sorbet").join("config"), ".\n").expect("failed to write config");
    let rb_file = dir.path().join("emit.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  sig { params(kind: T.untyped).returns(T.untyped) }\n",
            "  def emit(kind = :invalid)\n",
            "    kind\n",
            "  end\n",
            "end\n",
            "\n",
            "A.new.emit(:too_long)\n",
            "A.new.emit(\"custom message\")\n",
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert!(
        diags.is_empty(),
        "a literal default must not act as a declared constraint: {diags:?}"
    );
}

#[test]
fn diagnostics_flag_reports_sig_argument_type_mismatch() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(dir.path().join("sorbet")).expect("failed to create sorbet dir");
    fs::write(dir.path().join("sorbet").join("config"), ".\n").expect("failed to write config");
    let rb_file = dir.path().join("sig.rb");
    fs::write(
        &rb_file,
        "class A\n  sig { params(s: String).returns(Integer) }\n  def foo(s)\n    s.length\n  end\nend\n\nA.new.foo(42)\n",
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert_eq!(
        diags.len(),
        1,
        "sig param mismatch should be flagged: {diags:?}"
    );
    assert_eq!(diags[0]["expected_type"], "String");
    assert_eq!(diags[0]["param_name"], "s");
}

#[test]
fn diagnostics_flag_reports_rbs_file_argument_type_mismatch() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(dir.path().join("sig")).expect("failed to create sig dir");
    fs::write(
        dir.path().join("sig").join("greeter.rbs"),
        "class Greeter\n  def greet: (String) -> String\nend\n",
    )
    .expect("failed to write rbs");
    let rb_file = dir.path().join("app.rb");
    fs::write(&rb_file, "Greeter.new.greet(123)\n").expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert_eq!(
        diags.len(),
        1,
        "external .rbs param mismatch should be flagged: {diags:?}"
    );
    assert_eq!(diags[0]["expected_type"], "String");
}

// RBS's `path` (= `string | _ToPath`) is structural: any type with to_path / to_str
// conforms. Pathname / String are accepted, and only a surface-complete user class
// without to_path is flagged as a genuine new true positive.
#[test]
fn diagnostics_flag_structural_path_argument_conformance() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::create_dir_all(dir.path().join("sig")).expect("failed to create sig dir");
    fs::write(
        dir.path().join("sig").join("store.rbs"),
        "class PathStore\n  def store: (path) -> void\nend\n",
    )
    .expect("failed to write rbs");
    let rb_file = dir.path().join("app.rb");
    fs::write(
        &rb_file,
        concat!(
            "require \"pathname\"\n",
            "class Plain\n",
            "  def render; end\n",
            "end\n",
            "PathStore.new.store(Pathname.new(\"x\"))\n", // has to_path -> no flag
            "PathStore.new.store(\"str\")\n",             // String -> no flag
            "PathStore.new.store(Plain.new)\n",           // no to_path/to_str -> flag
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert_eq!(
        diags.len(),
        1,
        "only the to_path-less user class should be flagged: {diags:?}"
    );
    assert_eq!(diags[0]["line"], 7);
    assert_eq!(diags[0]["expected_type"], "path");
}

// overload: a call that can match either overload stays silent.
// An Integer argument against `(Integer) | (String)` matches the first, so no flag.
#[test]
fn diagnostics_overload_silent_when_one_overload_matches() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("overload_ok.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  #: (Integer) -> String\n",
            "  #: (String) -> String\n",
            "  def foo(x) = x.to_s\n",
            "end\n",
            "A.new.foo(1)\n",      // matches the Integer overload -> no flag
            "A.new.foo(\"ok\")\n", // matches the String overload -> no flag
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert!(
        diags.is_empty(),
        "an argument matching either overload must be silent: {diags:?}"
    );
}

// overload: only a call that fails to match every overload is reported.
// Passing a Symbol to `(Integer) | (String)` matches neither, so it's flagged.
#[test]
fn diagnostics_overload_reports_when_all_overloads_fail() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("overload_bad.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  #: (Integer) -> String\n",
            "  #: (String) -> String\n",
            "  def foo(x) = x.to_s\n",
            "end\n",
            "A.new.foo(:sym)\n", // matches neither overload -> flag
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert_eq!(
        diags.len(),
        1,
        "a symbol matching no overload must be reported: {diags:?}"
    );
    assert_eq!(diags[0]["method_name"], "foo");
    assert_eq!(diags[0]["param_name"], "x");
}

// overload: a call whose argument count matches no overload (arity mismatch only)
// does not trigger argument_type_mismatch (arity is the experimental check's domain).
#[test]
fn diagnostics_overload_silent_when_only_arity_mismatches() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("overload_arity.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  #: (Integer) -> String\n",
            "  #: (Integer, Integer) -> String\n",
            "  def foo(a, b = 0) = \"x\"\n",
            "end\n",
            "A.new.foo(1, 2, 3)\n", // 3 args matches no overload's arity
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert!(
        diags.is_empty(),
        "an arity-only mismatch must not be an argument_type_mismatch: {diags:?}"
    );
}

// overload: stays silent when the actual argument type is Unknown (e.g. untyped),
// since it can't be ruled out as a match (not definitely a No).
#[test]
fn diagnostics_overload_silent_when_actual_is_unknown() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("overload_unknown.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  #: (Integer) -> String\n",
            "  #: (String) -> String\n",
            "  def foo(x) = x.to_s\n",
            "end\n",
            "def run(v)\n",
            "  A.new.foo(v)\n", // v is untyped -> Unknown against every overload -> silent
            "end\n",
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert!(
        diags.is_empty(),
        "an unknown actual type must be silent under overloads: {diags:?}"
    );
}

// overload: regression check that behavior is unchanged for a single sig (no overload).
#[test]
fn diagnostics_single_sig_behavior_unchanged_alongside_overloads() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("single_sig.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  #: (String) -> Integer\n",
            "  def foo(s) = s.length\n",
            "end\n",
            "A.new.foo(1)\n", // single-sig mismatch -> flagged as before
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert_eq!(
        diags.len(),
        1,
        "single-sig mismatch must still be reported: {diags:?}"
    );
    assert_eq!(diags[0]["expected_type"], "String");
    assert_eq!(diags[0]["param_name"], "s");
}

// In `a, b = s.split('.')` on an untyped param `s`, the base (`s.split`'s return
// type) is unresolved, so slots beyond the first must not narrow to nil (it could be
// an array element, so untyped is correct). Narrowing to nil would produce a false
// argument_type_mismatch wherever `b` is passed into a typed param.
#[test]
fn diagnostics_does_not_flag_destructured_slot_from_unknown_base() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("destructure.rb");
    fs::write(
        &rb_file,
        concat!(
            "class Sink\n",
            "  #: (String) -> void\n",
            "  def take(s); end\n",
            "end\n",
            "def run(raw)\n",
            "  first, second = raw.split(\",\")\n",
            "  Sink.new.take(second)\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert!(
        diags.is_empty(),
        "destructured slot from an unknown base is untyped, not nil: {diags:?}"
    );
}

#[test]
fn diagnostics_flag_checks_array_optional_keyword_argument_shapes() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("shapes.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  #: (Array[Integer]) -> void\n",
            "  def arr(xs); end\n",
            "  #: (String?) -> void\n",
            "  def opt(s); end\n",
            "  #: (name: String) -> void\n",
            "  def kw(name:); end\n",
            "end\n",
            "a = A.new\n",
            "a.arr([1, 2])\n",     // ok
            "a.arr([\"x\"])\n",    // flag: element String vs Integer
            "a.opt(nil)\n",        // ok: optional
            "a.opt(\"x\")\n",      // ok
            "a.opt(1)\n",          // flag: Integer vs String?
            "a.kw(name: \"x\")\n", // ok
            "a.kw(name: 7)\n",     // flag: Integer vs String
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    let lines: Vec<i64> = diags
        .iter()
        .map(|d| d["line"].as_i64().expect("line"))
        .collect();
    assert_eq!(
        lines,
        vec![11, 14, 16],
        "array element, optional, and keyword mismatches should be flagged once each: {diags:?}"
    );
}

#[test]
fn diagnostics_flag_does_not_flag_correct_or_inferred_arguments() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("clean.rb");
    fs::write(
        &rb_file,
        concat!(
            // Inferred (unannotated) params must never be checked.
            "class Inferred\n",
            "  def foo(s); s; end\n",
            "end\n",
            "Inferred.new.foo(1)\n",
            "Inferred.new.foo(\"x\")\n",
            // Annotated method called with correct types and a subclass.
            "class Animal; end\n",
            "class Dog < Animal; end\n",
            "class Zoo\n",
            "  #: (Animal) -> void\n",
            "  def admit(a); end\n",
            "end\n",
            "Zoo.new.admit(Dog.new)\n",
        ),
    )
    .expect("failed to write");

    let diags = argument_type_mismatches(&rb_file);
    assert!(
        diags.is_empty(),
        "inferred params, correct types, and subclasses must not be flagged: {diags:?}"
    );
}

#[test]
fn diagnostics_flag_missing_method_output_omits_argument_fields() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("missing.rb");
    fs::write(&rb_file, "class A\nend\nA.new.nope\n").expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout.lines().next().expect("expected a diagnostic");
    let diag: serde_json::Value = serde_json::from_str(line).expect("valid JSON");
    assert_eq!(diag["code"], "missing_method");
    // Argument-only fields must be skipped for non-argument diagnostics.
    assert!(diag.get("expected_type").is_none(), "got: {diag}");
    assert!(diag.get("param_name").is_none(), "got: {diag}");
}

/// A concern that exposes class methods via a nested `ClassMethods` module
/// (the `extend ActiveSupport::Concern` + `module ClassMethods` form) must
/// resolve on an including class — including across files and through an
/// absolute `include ::Concern` reference — so the class methods aren't
/// reported as missing.
#[test]
fn diagnostics_resolve_concern_class_methods_cross_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("write Gemfile");
    let models = dir.path().join("app").join("models");
    let concerns = models.join("concerns");
    fs::create_dir_all(&concerns).expect("create dirs");
    fs::write(
        concerns.join("loggable.rb"),
        r#"module Loggable
  extend ActiveSupport::Concern

  module ClassMethods
    def create_log(kind)
      kind
    end
  end
end
"#,
    )
    .expect("write concern");
    fs::write(
        models.join("activity.rb"),
        r#"class Activity
  include ::Loggable

  def self.run
    create_log(1)
  end
end

class Caller
  def go
    Activity.create_log(2)
  end
end
"#,
    )
    .expect("write model");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("create_log"),
        "concern ClassMethods must resolve on the including class: {stdout}"
    );
}

#[test]
fn diagnostics_resolve_active_support_concern_class_methods_on_includer() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("write Gemfile");
    let concerns = dir.path().join("app").join("models").join("concerns");
    fs::create_dir_all(&concerns).expect("create dirs");
    fs::write(
        concerns.join("scopes.rb"),
        r#"module Scopes
  extend ActiveSupport::Concern

  class_methods do
    def roots
      all
    end
  end
end
"#,
    )
    .expect("write concern");
    fs::write(
        dir.path().join("app").join("models").join("model.rb"),
        r#"class Model
  include Scopes

  def self.all = []
end

Model.roots
"#,
    )
    .expect("write model");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("Scopes#all"),
        "Concern class methods must resolve against includer singletons: {stdout}"
    );
}

/// `sig` (and other `sorbet-runtime` markers) must resolve only where `T::Sig`
/// is actually mixed in — per-class `extend T::Sig` or a global
/// `class Module; include T::Sig` — and otherwise be reported as undefined.
#[test]
fn diagnostics_resolve_sig_only_when_t_sig_mixed_in() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("sig_mix.rb");
    fs::write(
        &rb_file,
        concat!(
            "class WithExtend\n",
            "  extend T::Sig\n",
            "  sig { void }\n", // resolved via per-class extend
            "  def a = 1\n",
            "end\n",
            "class Module\n",
            "  include T::Sig\n",
            "end\n",
            "class ViaGlobal\n",
            "  sig { void }\n", // resolved via global Module include
            "  def b = 2\n",
            "end\n",
        ),
    )
    .expect("write");
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("`sig`"),
        "sig must resolve where T::Sig is mixed in: {stdout}"
    );

    // No T::Sig anywhere → `sig` is genuinely undefined and must be flagged.
    // Use a separate workspace so the global `class Module; include T::Sig`
    // above is not picked up as a context definition.
    let bare_dir = tempfile::tempdir().expect("failed to create tempdir");
    let bare = bare_dir.path().join("sig_bare.rb");
    fs::write(&bare, "class Foo\n  sig { void }\n  def a = 1\nend\n").expect("write");
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(bare.to_str().unwrap())
        .output()
        .expect("run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Method `sig` not found"),
        "sig must be flagged when T::Sig is not mixed in: {stdout}"
    );
}

/// A `sig { ... }` block body is type DSL, not runtime code: `returns` / `void` /
/// `params` inside it must never be diagnosed as calls on the enclosing class,
/// for both the global `class Module; include T::Sig` mixin and per-class
/// `extend T::Sig`. A genuine typo elsewhere in the file must still be flagged.
#[test]
fn diagnostics_do_not_flag_sig_block_body_as_code() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("sig_body.rb");
    fs::write(
        &rb_file,
        concat!(
            "class Module\n",
            "  include T::Sig\n",
            "end\n",
            "class Helper\n",
            "  def real_method\n",
            "    1\n",
            "  end\n",
            "end\n",
            "class SigUser\n",
            "  sig { void }\n",
            "  def a\n",
            "  end\n",
            "  sig { returns(T.nilable(Integer)) }\n",
            "  def b\n",
            "    nil\n",
            "  end\n",
            "  sig { params(name: String).returns(String) }\n",
            "  def c(name)\n",
            "    name\n",
            "  end\n",
            "  def typo_caller\n",
            "    Helper.new.nope_typo\n",
            "  end\n",
            "end\n",
            "class ExtendSigUser\n",
            "  extend T::Sig\n",
            "  sig { returns(Integer) }\n",
            "  def d\n",
            "    1\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        !stdout.contains("Method `returns` not found"),
        "sig block `returns` must not be diagnosed as a call: {stdout}"
    );
    assert!(
        !stdout.contains("Method `void` not found"),
        "sig block `void` must not be diagnosed as a call: {stdout}"
    );
    assert!(
        !stdout.contains("Method `params` not found"),
        "sig block `params` must not be diagnosed as a call: {stdout}"
    );
    assert!(
        stdout.contains("Method `nope_typo` not found for `Helper`"),
        "a genuine typo on a fully-known class must still be reported: {stdout}"
    );
}

// A class referenced before it is known is left in the workspace registry as
// an empty speculative stub. That stub must not shadow the authoritative
// definition the project's `sorbet/rbi/` carries — otherwise every tapioca
// model surfaces as an undefined constant. See `ClassData::has_type_substance`.
#[test]
fn diagnostics_loads_class_defined_only_in_sorbet_rbi() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rbi_dir = dir.path().join("sorbet").join("rbi").join("dsl");
    fs::create_dir_all(&rbi_dir).expect("failed to create rbi dir");
    fs::write(
        rbi_dir.join("foo_direct.rbi"),
        "# typed: true\nclass FooDirect\n  def hello; end\nend\n",
    )
    .expect("failed to write rbi");
    let rb_file = dir.path().join("main.rb");
    fs::write(&rb_file, "FooDirect.new.hello\n").expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.trim().is_empty(),
        "constant and method defined in sorbet/rbi must resolve, got: {stdout}"
    );
}

// Tapioca emits `include GeneratedAttributeMethods` *before* the nested module
// it defines, so the mixin edge stores the bare name while the methods live at
// `Owner::GeneratedAttributeMethods`. Loading the owner from `sorbet/rbi/` must
// pull that nested module in, or every generated column/dirty-tracking method
// is a false positive.
#[test]
fn diagnostics_resolves_tapioca_nested_generated_methods() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rbi_dir = dir
        .path()
        .join("sorbet")
        .join("rbi")
        .join("dsl")
        .join("account");
    fs::create_dir_all(&rbi_dir).expect("failed to create rbi dir");
    fs::write(
        rbi_dir.join("shop_user.rbi"),
        "# typed: true\n\
         class Account::ShopUser\n\
        \x20 include GeneratedAttributeMethods\n\n\
        \x20 module GeneratedAttributeMethods\n\
        \x20   def person_id; end\n\
        \x20   def person_id_changed?; end\n\
        \x20 end\n\
         end\n",
    )
    .expect("failed to write rbi");
    let rb_file = dir.path().join("main.rb");
    fs::write(
        &rb_file,
        "u = Account::ShopUser.new\nu.person_id\nu.person_id_changed?\nu.no_such_method\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("person_id"),
        "person_id / person_id_changed? from the nested module must resolve, got: {stdout}"
    );
    assert!(
        stdout.contains("Method `no_such_method` not found"),
        "a genuinely undefined method must still be flagged, got: {stdout}"
    );
}

// Passing a subset of a project's `.rb` files to `--diagnostics` must still
// resolve definitions living in the other project files. The other files are
// scanned as definitions-only *context* (skeleton merged, no diagnostics
// emitted). The four cases below reduce the FP patterns observed in a real
// Sorbet-clean app to minimal names.

fn diagnostics_for_target(target: &std::path::Path) -> String {
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(target.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).into_owned()
}

// A cwd-relative target inside a project subdirectory must still discover the
// workspace: the root climb from a relative parent reaches the empty path,
// which must normalize to `.` instead of yielding zero context files.
#[test]
fn diagnostics_resolve_cross_file_with_relative_target_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("Gemfile"), "source 'https://example.org'\n").expect("write gemfile");
    let app = dir.path().join("app");
    fs::create_dir_all(&app).expect("mkdir app");
    fs::write(app.join("a.rb"), "class A\n  def call = B.new.hello\nend\n").expect("write a");
    fs::write(app.join("b.rb"), "class B\n  def hello = 1\nend\n").expect("write b");

    let output = tyda_bin()
        .current_dir(dir.path())
        .arg("--diagnostics")
        .arg("app/a.rb")
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.trim().is_empty(),
        "relative target must discover workspace context from cwd: {stdout}"
    );
}

// A constant and instance method defined in another, unpassed file must resolve
// from context so the target file shows no unresolved_constant / missing_method.
#[test]
fn diagnostics_resolve_cross_file_constant_reference() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = dir.path().join("a.rb");
    fs::write(&a, "class A\n  def call = B.new.hello\nend\n").expect("write a");
    fs::write(dir.path().join("b.rb"), "class B\n  def hello = 1\nend\n").expect("write b");

    let stdout = diagnostics_for_target(&a);
    assert!(
        stdout.trim().is_empty(),
        "cross-file constant B and method hello must resolve from context: {stdout}"
    );
}

// A parent class (and its inherited method) defined in another, unpassed file
// must resolve so the target's subclass reference shows no FP.
#[test]
fn diagnostics_resolve_cross_file_parent_class_method() {
    let dir = tempfile::tempdir().expect("tempdir");
    let g = dir.path().join("g.rb");
    fs::write(
        &g,
        "class G\n  def run\n    obj = C.new\n    obj.shared_method\n  end\nend\n",
    )
    .expect("write g");
    fs::write(dir.path().join("c.rb"), "class C < Base\nend\n").expect("write c");
    fs::write(
        dir.path().join("base.rb"),
        "class Base\n  def shared_method = 1\nend\n",
    )
    .expect("write base");

    let stdout = diagnostics_for_target(&g);
    assert!(
        stdout.trim().is_empty(),
        "subclass C, parent Base, and inherited shared_method must resolve from context: {stdout}"
    );
}

// `attr_accessor` with multiple symbols in another, unpassed file must generate
// the readers so callers in the target file resolve them.
#[test]
fn diagnostics_resolve_cross_file_attr_accessor_symbols() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path().join("d.rb");
    fs::write(
        &d,
        "class D\n  def run\n    h = Holder.new\n    h.foo\n    h.bar\n  end\nend\n",
    )
    .expect("write d");
    fs::write(
        dir.path().join("holder.rb"),
        "class Holder\n  attr_accessor :foo, :bar\nend\n",
    )
    .expect("write holder");

    let stdout = diagnostics_for_target(&d);
    assert!(
        stdout.trim().is_empty(),
        "constant Holder and both attr_accessor readers must resolve from context: {stdout}"
    );
}

// A Rails `scope` (a DSL plugin expansion) in another, unpassed model must
// generate the singleton scope method so the target's call resolves.
#[test]
fn diagnostics_resolve_cross_file_rails_scope() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("write Gemfile");
    let models = dir.path().join("app").join("models");
    fs::create_dir_all(&models).expect("models dir");
    fs::write(
        models.join("application_record.rb"),
        "class ApplicationRecord < ActiveRecord::Base\nend\n",
    )
    .expect("write application_record");
    fs::write(
        models.join("f.rb"),
        "class F < ApplicationRecord\n  scope :active, -> { where(active: true) }\nend\n",
    )
    .expect("write f");
    let e = models.join("e.rb");
    fs::write(&e, "class E\n  def run = F.active\nend\n").expect("write e");

    let stdout = diagnostics_for_target(&e);
    assert!(
        stdout.trim().is_empty(),
        "constant F and its cross-file scope :active must resolve from context: {stdout}"
    );
}

// Context files are scanned for definitions only and never contribute
// diagnostics: an error inside an unpassed file must not appear in the output
// for the passed target.
#[test]
fn diagnostics_do_not_leak_from_context_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = dir.path().join("a.rb");
    fs::write(&a, "class A\n  def call = B.new.hello\nend\n").expect("write a");
    fs::write(
        dir.path().join("b.rb"),
        "class B\n  def hello = 1\n  def oops = totally_missing_helper\nend\n",
    )
    .expect("write b");

    let stdout = diagnostics_for_target(&a);
    assert!(
        !stdout.contains("totally_missing_helper"),
        "a context file's own missing method must not be reported: {stdout}"
    );
    assert!(
        !stdout.contains("b.rb"),
        "no diagnostic should reference the context file b.rb: {stdout}"
    );
}

/// Pins down the fix for a quality gap on the deferred (CLI batch) path: param-receiver
/// calls whose caller lives in a different file reach the same concrete type as on the
/// full path (4 cases: scalar / generic element / block / record key).
#[test]
fn analyze_batch_resolves_param_receiver_calls_across_files() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("sample.rb"),
        concat!(
            "class Sample\n",
            "  def up(s) = s.upcase\n",
            "  def first_of(arr) = arr.first\n",
            "  def mapped(arr) = arr.map { |x| x }\n",
            "  def keyed(h) = h[:key]\n",
            "end\n",
        ),
    )
    .expect("failed to write sample.rb");
    fs::write(
        dir.path().join("caller.rb"),
        concat!(
            "class Caller\n",
            "  def use\n",
            "    sample = Sample.new\n",
            "    sample.up(\"a\")\n",
            "    sample.first_of([1, 2])\n",
            "    sample.mapped([1, 2])\n",
            "    sample.keyed({ key: 1 })\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write caller.rb");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for expected in [
        "def up: (String s) -> String",
        "def first_of: (Array[Integer] arr) -> Integer?",
        "def mapped: (Array[Integer] arr) -> Array[Integer]",
        "def keyed: ({ key: Integer } h) -> Integer",
    ] {
        assert!(
            stdout.contains(expected),
            "expected `{expected}` in batch output, got: {stdout}"
        );
    }
}

#[test]
fn analyze_keeps_a_parameter_untyped_when_part_of_an_argument_is_unknown() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("members.rb"),
        concat!(
            "class MembersHelper\n",
            "  def data(members:, invited:)\n",
            "    { user: list_data(members), invite: list_data(invited.nil? ? [] : invited) }\n",
            "  end\n",
            "\n",
            "  def list_data(members) = members.size\n",
            "end\n",
        ),
    )
    .expect("failed to write members.rb");
    fs::write(
        dir.path().join("finder.rb"),
        concat!(
            "class Finder\n",
            "  def initialize(cursor)\n",
            "    decoded = decode(cursor)\n",
            "    return unless decoded\n",
            "    after(decoded, 1)\n",
            "  end\n",
            "\n",
            "  def first_page(limit) = after(nil, limit)\n",
            "  def after(cursor, limit) = cursor.nil?\n",
            "  def decode(cursor) = Cursor.parse(cursor)\n",
            "end\n",
        ),
    )
    .expect("failed to write finder.rb");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `members` and `decoded` come from no known caller, so their calls are no reason to
    // narrow the parameter to the other calls' `[]` or `nil`.
    for expected in [
        "def list_data: (untyped members) -> untyped",
        "def after: (untyped cursor, Integer limit) -> untyped",
    ] {
        assert!(
            stdout.contains(expected),
            "expected `{expected}` in batch output, got: {stdout}"
        );
    }
}

fn diagnostic_method_names(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "missing_method")
        .map(|d| d["method_name"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Fix 1: a bare call inside a method of `M::ClassMethods` is not treated as missing
/// if it can be resolved on the singleton face of a class that includes M. Here
/// `configured_value`, called from a method of `Ext::ClassMethods`, resolves via
/// includer `C`'s singleton (coming from `Provider::ClassMethods`).
#[test]
fn diagnostics_resolves_class_methods_bare_call_via_includer_singleton() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("class_methods_lift.rb");
    fs::write(
        &rb_file,
        r#"module Ext
  module ClassMethods
    def build = configured_value
  end
end

module Provider
  module ClassMethods
    def configured_value = 42
  end
end

class C
  include Ext
  include Provider
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !diagnostic_method_names(&stdout).contains(&"configured_value".to_string()),
        "class-method bare call resolvable via includer singleton must not be reported: {stdout}"
    );
}

/// Fix 4: a bare call in a module with no static mixin edge (include / prepend /
/// extend) is suppressed since the runtime host is unknown. When there are includers
/// but the call resolves on none of them, it's still reported as before (checks both
/// directions).
#[test]
fn diagnostics_suppresses_bare_call_in_module_without_static_mixin_edge() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");

    // Direction A: zero includers -> suppressed.
    let lonely = dir.path().join("lonely.rb");
    fs::write(
        &lonely,
        "module Lonely\n  def work\n    totally_absent_helper\n  end\nend\n",
    )
    .expect("failed to write");
    let out_a = tyda_bin()
        .arg("--diagnostics")
        .arg(lonely.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(out_a.status.success());
    let stdout_a = String::from_utf8_lossy(&out_a.stdout);
    assert!(
        !diagnostic_method_names(&stdout_a).contains(&"totally_absent_helper".to_string()),
        "bare call in a module with no static mixin edge must be suppressed: {stdout_a}"
    );

    // Direction B: includers exist but the call resolves on none of them -> reported.
    let shared = dir.path().join("shared.rb");
    fs::write(
        &shared,
        "module Shared\n  def work\n    totally_absent_helper\n  end\nend\n\nclass Host\n  include Shared\nend\n",
    )
    .expect("failed to write");
    let out_b = tyda_bin()
        .arg("--diagnostics")
        .arg(shared.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(out_b.status.success());
    let stdout_b = String::from_utf8_lossy(&out_b.stdout);
    assert!(
        diagnostic_method_names(&stdout_b).contains(&"totally_absent_helper".to_string()),
        "bare call unresolved on all includers must still be reported: {stdout_b}"
    );
}

/// Fix 2: does not raise argument_type_mismatch when the actual is an unresolved type
/// variable (a phantom nominalized from Sorbet's unbound `T.type_parameter(:U)`).
/// Confirms, as a control, that a concrete mismatch (Integer -> String) on the same
/// method is still reported.
// A call without a block takes the `return x unless block_given?` value, also when the
// method is defined in another file.
#[test]
fn diagnostics_take_blockless_return_across_files() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("reader.rb"),
        concat!(
            "class Reader\n",
            "  def self.open\n",
            "    reader = new\n",
            "    return reader unless block_given?\n",
            "    begin\n",
            "      yield reader\n",
            "    ensure\n",
            "      reader.close\n",
            "    end\n",
            "    nil\n",
            "  end\n",
            "\n",
            "  def close = nil\n",
            "  def each = nil\n",
            "end\n",
        ),
    )
    .expect("failed to write");
    fs::write(
        dir.path().join("user.rb"),
        "class User\n  def run\n    reader = Reader.open\n    reader.each\n  end\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("missing_method"),
        "a blockless call does not return the block path's nil: {stdout}"
    );
}

#[test]
fn diagnostics_silences_argument_mismatch_for_unresolved_type_variable() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("type_var_arg.rb");
    fs::write(
        &rb_file,
        r#"# typed: true
class Gen
  extend T::Sig
  sig { type_parameters(:U).params(blk: T.proc.returns(T.type_parameter(:U))).returns(T.type_parameter(:U)) }
  def self.run(&blk)
    yield
  end
end

class Consumer
  extend T::Sig
  sig { params(s: String).void }
  def self.take(s); end

  def self.go
    v = Gen.run { unknown_value }
    take(v)
    take(123)
  end
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mismatches: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "argument_type_mismatch")
        .collect();
    // The type-variable actual stays silent; only the concrete mismatch (123) is reported.
    assert_eq!(
        mismatches.len(),
        1,
        "only the concrete Integer mismatch should be reported: {stdout}"
    );
    assert_eq!(mismatches[0]["actual_type"], "123");
}

// A bare `Class` / `Module` receiver's actual class is unknown, so a call to a
// method not on its instance surface is undecidable (metaprogramming can delegate to
// the real class), and missing_method is suppressed. A genuine Class instance method
// (e.g. `.name`) resolves and is never reported.
#[test]
fn diagnostics_flag_suppresses_missing_method_on_bare_class_or_module_receiver() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("class_recv.rb");
    fs::write(
        &rb_file,
        concat!(
            "class A\n",
            "  #: (Class klass) -> void\n",
            "  def f(klass)\n",
            "    klass.reflect_on_association(:foo)\n", // not on the Class surface -> suppressed
            "  end\n",
            "  #: (Module m) -> void\n",
            "  def g(m)\n",
            "    m.totally_made_up_method\n", // not on the Module surface -> suppressed
            "  end\n",
            "  #: (Class k) -> void\n",
            "  def h(k)\n",
            "    k.definitly_a_typo\n", // not on the Class surface -> suppressed
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let messages: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "missing_method")
        .filter_map(|d| d["message"].as_str().map(str::to_string))
        .collect();
    assert!(
        messages.is_empty(),
        "missing methods on bare Class / Module receivers must be suppressed: {messages:?}"
    );
}

#[test]
fn union_missing_method_treats_bare_class_surface_as_unknown() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("union_class_recv.rb");
    fs::write(
        &rb_file,
        concat!(
            "#: (Class | String) -> void\n",
            "def check(receiver)\n",
            "  receiver.reflect_on_association(:foo)\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let messages: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|diagnostic| diagnostic["code"] == "missing_method")
        .filter_map(|diagnostic| diagnostic["message"].as_str().map(str::to_string))
        .collect();

    assert_eq!(
        messages.len(),
        1,
        "only the String member is closed: {stdout}"
    );
    assert!(
        messages[0].contains("String"),
        "wrong union member: {messages:?}"
    );
}

// A qualified constant path's head goes through the same 3-phase resolution as a
// bare constant (lexical -> ancestor -> top-level). Confirms that a qualified path
// whose head names a nested namespace in an included module resolves, and doesn't
// trigger a false `unresolved_constant`.
#[test]
fn diagnostics_flag_resolves_qualified_path_head_through_include() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("const_head.rb");
    fs::write(
        &rb_file,
        concat!(
            "module Formats\n",
            "  module MyBridge\n",
            "    HEADERS = [1, 2]\n",
            "  end\n",
            "end\n",
            "class Reader\n",
            "  include Formats\n",
            "  def headers = MyBridge::HEADERS\n", // head resolves via include -> no uc
            "end\n",
        ),
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let unresolved: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "unresolved_constant")
        .filter_map(|d| d["message"].as_str().map(str::to_string))
        .collect();
    assert!(
        unresolved.is_empty(),
        "qualified path head resolvable through an include must not be flagged: {unresolved:?}"
    );
}

/// Draper `delegate_all` decorator: an undefined bare call inside a decorator
/// method is delegated to the decorated model via `method_missing` at runtime,
/// so it must not be reported as a missing method — even when the decorated
/// model lives in another file (the eager method-copy cannot see it yet).
/// A decorator WITHOUT `delegate_all` still reports its own unresolved calls.
#[test]
fn diagnostics_flag_suppresses_draper_delegate_all_bare_calls() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"draper\"\n").expect("failed to write Gemfile");
    let models = dir.path().join("app").join("models");
    let decorators = dir.path().join("app").join("decorators");
    fs::create_dir_all(&models).expect("mkdir models");
    fs::create_dir_all(&decorators).expect("mkdir decorators");
    // A substantive `Draper::Decorator` base so the decorator's ancestor chain
    // is fully known (mirrors a project shipping the gem's RBI). Without a known
    // base the surface is "unknown" and every decorator is suppressed anyway, so
    // this is what makes the delegate_all vs plain distinction observable.
    fs::write(
        dir.path().join("draper.rb"),
        "module Draper\n  class Decorator\n  end\nend\n",
    )
    .expect("write draper base");
    fs::write(
        models.join("widget.rb"),
        "class Widget\n  def account_creatable? = true\nend\n",
    )
    .expect("write model");
    fs::write(
        decorators.join("widget_decorator.rb"),
        r#"class WidgetDecorator < Draper::Decorator
  delegate_all
  def account_creatable
    account_creatable? ? 1 : 0
  end
end
"#,
    )
    .expect("write delegate_all decorator");
    fs::write(
        decorators.join("plain_decorator.rb"),
        r#"class PlainDecorator < Draper::Decorator
  def broken
    definitely_missing
  end
end
"#,
    )
    .expect("write plain decorator");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(dir.path().join("draper.rb").to_str().unwrap())
        .arg(models.join("widget.rb").to_str().unwrap())
        .arg(decorators.join("widget_decorator.rb").to_str().unwrap())
        .arg(decorators.join("plain_decorator.rb").to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let missing: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "missing_method")
        .filter_map(|d| d["unresolved_method"].as_str().map(str::to_string))
        .collect();
    assert!(
        !missing.iter().any(|m| m.starts_with("WidgetDecorator#")),
        "delegate_all decorator bare calls must be suppressed: {missing:?}"
    );
    assert!(
        missing
            .iter()
            .any(|m| m == "PlainDecorator#definitely_missing"),
        "a decorator without delegate_all still reports unresolved calls: {missing:?}"
    );
}

/// `x.instance_eval { m }` switches `self` to the receiver. When the receiver
/// type is unknown (an untyped param), the bare call's owner cannot be named,
/// so no missing-method verdict is possible — the call must be suppressed
/// instead of being reported against the enclosing class.
#[test]
fn diagnostics_flag_suppresses_instance_eval_bare_calls_on_unknown_receiver() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("report.rb");
    fs::write(
        &rb_file,
        r#"class Report
  def useless?(profile)
    profile.instance_eval do
      blank? || full_name.blank?
    end
  end
end
"#,
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let missing: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "missing_method")
        .filter_map(|d| d["unresolved_method"].as_str().map(str::to_string))
        .collect();
    assert!(
        missing.is_empty(),
        "instance_eval bare calls on an unknown receiver must not be reported as missing on the enclosing class: {missing:?}"
    );
}

// Resolves a nested module constant in an included module (`Formats::MyBridge::HEADERS`)
// even when the defining file and the referencing file differ. On the per-file
// diagnostics replay path, the other file's definition lives in the external registry,
// so this confirms the ancestor-chain walk can traverse both registries read-only
// (regression guard for cross-file deferral).
#[test]
fn diagnostics_flag_resolves_nested_module_constant_across_files() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let formats = dir.path().join("formats.rb");
    let reader = dir.path().join("reader.rb");
    fs::write(
        &formats,
        concat!(
            "module Outer\n",
            "  module Formats\n",
            "    module MyBridge\n",
            "      HEADERS = ['a', 'b'].freeze\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write formats");
    fs::write(
        &reader,
        concat!(
            "module Outer\n",
            "  class Reader\n",
            "    include Formats\n",
            "    def count\n",
            "      MyBridge::HEADERS.size\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write reader");

    // --diagnostics: the referencing file must not report unresolved_constant.
    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(formats.to_str().unwrap())
        .arg(reader.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let unresolved: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "unresolved_constant")
        .filter_map(|d| d["message"].as_str().map(str::to_string))
        .collect();
    assert!(
        unresolved.is_empty(),
        "cross-file nested-module constant must resolve, no unresolved_constant: {unresolved:?}"
    );

    // --verbose: re-infers the referencing side with external context, and
    // `MyBridge::HEADERS.size` resolves to Integer (tuple size = literal 2).
    let verbose = tyda_bin()
        .arg("--verbose")
        .arg(formats.to_str().unwrap())
        .arg(reader.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(verbose.status.success());
    let rbs = String::from_utf8_lossy(&verbose.stdout);
    assert!(
        rbs.contains("def count: -> 2"),
        "cross-file constant type must resolve (HEADERS.size -> Integer literal 2): {rbs}"
    );
}

// Using a declared constant whose value type falls to `untyped` (an alias like
// `E = ::Foo::BAR` to an unresolved constant in another file) as a method-call
// receiver does not trigger a false `unresolved_constant`. Being declared makes it
// Unknown rather than "undefined"; a genuinely undefined constant receiver
// (`Bogus.method`) is still reported as before.
#[test]
fn diagnostics_flag_does_not_report_declared_but_untyped_constant_receiver() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    // Declare a constant whose value type becomes untyped via an unresolved cross-file alias.
    let alias = dir.path().join("alias.rb");
    fs::write(
        &alias,
        concat!(
            "class Codes\n",
            "  SIZE_LIST = ::Widgets::Widget::SIZES\n",
            "end\n",
        ),
    )
    .expect("failed to write alias");
    // Use both a declared-untyped constant and a genuinely undefined constant as receivers.
    let user = dir.path().join("user.rb");
    fs::write(
        &user,
        concat!(
            "class Reader\n",
            "  def known(x) = Codes::SIZE_LIST.include?(x)\n",
            "  def unknown(x) = Missing::Absent.include?(x)\n",
            "end\n",
        ),
    )
    .expect("failed to write user");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(alias.to_str().unwrap())
        .arg(user.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let unresolved: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "unresolved_constant")
        .filter_map(|d| d["message"].as_str().map(str::to_string))
        .collect();
    // `Codes::SIZE_LIST` is declared -> not reported. `Missing::Absent` is undefined -> reported.
    assert!(
        !unresolved.iter().any(|m| m.contains("SIZE_LIST")),
        "declared-but-untyped constant receiver must not be flagged: {unresolved:?}"
    );
    assert!(
        unresolved.iter().any(|m| m.contains("Missing::Absent")),
        "genuinely undefined constant receiver must still be flagged: {unresolved:?}"
    );
}

// Resolves a nested class under a stdlib module (`OpenSSL`) as a receiver even without
// referencing the module itself directly. `OpenSSL::X509::Store` and friends are
// declared nested inside `module OpenSSL` in openssl.rbs, so they don't show up in the
// stem index, but the head of the unresolved qualified constant (`OpenSSL`) matches a
// stdlib top-level declaration, so the head gets loaded and pulls in the nested
// declarations. Also pins down that a sig return-type reference creating an empty
// stub doesn't block that load.
#[test]
fn diagnostics_flag_resolves_nested_stdlib_constant_via_head_load() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("verifier.rb");
    fs::write(
        &rb_file,
        concat!(
            "# typed: true\n",
            "module AppStoreServer\n",
            "  class Verifier\n",
            "    sig { returns(OpenSSL::X509::Store) }\n",
            "    def store = OpenSSL::X509::Store.new\n",
            "    def cert = OpenSSL::X509::Certificate.new\n",
            "    def pkcs7 = OpenSSL::PKCS7.new\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write");

    let stdout = diagnostics_for_target(&rb_file);
    let unresolved: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "unresolved_constant")
        .filter_map(|d| d["message"].as_str().map(str::to_string))
        .collect();
    assert!(
        !unresolved.iter().any(|m| m.contains("OpenSSL")),
        "nested OpenSSL constants must resolve via head lazy-load: {unresolved:?}"
    );
}

#[test]
fn diagnostics_output_is_deterministic() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");

    // Subdirectories and files are created in non-alphabetical order so that
    // raw `fs::read_dir` order (filesystem-dependent) would disagree with the
    // lexicographic traversal order the CLI must produce.
    let sub_dirs = ["zeta", "alpha", "mu"];
    let file_names = ["z_file", "q_file", "a_file", "m_file", "b_file"];
    // The one file that emits two diagnostics whose category-grouped collection
    // order (missing_method, then unresolved_constant) would invert their line
    // order; sorted-by-position output must put them back in line order.
    let special_sub = "mu";
    let special_file = "b_file";

    let mut widget_idx = 0usize;
    let mut total_files = 0usize;
    for sub in sub_dirs {
        let sub_dir = dir.path().join(sub);
        fs::create_dir(&sub_dir).expect("failed to create subdir");
        for fname in file_names {
            let content = if sub == special_sub && fname == special_file {
                concat!(
                    "class OrderSpecial\n",
                    "  def early = Foo.new.something\n\n",
                    "  def identity = object_id\n",
                    "end\n\n",
                    "OrderSpecial.new.missing_method_special\n",
                )
                .to_string()
            } else {
                widget_idx += 1;
                format!(
                    "class Widget{widget_idx}\n  def identity = object_id\nend\n\nWidget{widget_idx}.new.missing_method_{widget_idx}\n"
                )
            };
            fs::write(sub_dir.join(format!("{fname}.rb")), content).expect("failed to write");
            total_files += 1;
        }
    }
    // Root-level files too, also created out of alphabetical order.
    for fname in ["y_root", "b_root"] {
        widget_idx += 1;
        let content = format!(
            "class Widget{widget_idx}\n  def identity = object_id\nend\n\nWidget{widget_idx}.new.missing_method_{widget_idx}\n"
        );
        fs::write(dir.path().join(format!("{fname}.rb")), content).expect("failed to write");
        total_files += 1;
    }

    let run = || {
        let output = tyda_bin()
            .arg("--diagnostics")
            .arg(dir.path().to_str().unwrap())
            .output()
            .expect("failed to run");
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    let first = run();
    let second = run();

    assert!(!first.is_empty(), "expected non-empty diagnostics output");
    assert_eq!(
        first, second,
        "diagnostics JSONL output must be byte-identical across runs"
    );

    let diagnostics: Vec<serde_json::Value> = first
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic should be JSON"))
        .collect();
    // One diagnostic per plain file, plus two (not one) from the special file.
    assert_eq!(
        diagnostics.len(),
        total_files + 1,
        "expected one diagnostic per plain file plus two from the special file: {diagnostics:?}"
    );

    let paths: Vec<&str> = diagnostics
        .iter()
        .map(|d| d["path"].as_str().expect("path field"))
        .collect();
    assert!(
        paths.windows(2).all(|w| w[0] <= w[1]),
        "file paths in JSONL must appear in lexicographic traversal order: {paths:?}"
    );

    // Within the special file, diagnostics must be in position (line) order,
    // not category-grouped order (missing_method would otherwise precede
    // unresolved_constant despite occurring on a later line).
    // Path::ends_with compares whole components, so the check is separator-agnostic (Windows emits `\`).
    let special_path_suffix = std::path::Path::new(special_sub).join(format!("{special_file}.rb"));
    let special_diags: Vec<&serde_json::Value> = diagnostics
        .iter()
        .filter(|d| {
            d["path"]
                .as_str()
                .is_some_and(|p| std::path::Path::new(p).ends_with(&special_path_suffix))
        })
        .collect();
    assert_eq!(
        special_diags.len(),
        2,
        "special file should emit exactly two diagnostics: {diagnostics:?}"
    );
    assert_eq!(special_diags[0]["code"], "unresolved_constant");
    assert_eq!(special_diags[1]["code"], "missing_method");
    assert!(
        special_diags[0]["line"].as_u64().unwrap() < special_diags[1]["line"].as_u64().unwrap(),
        "special file diagnostics must be in position order: {special_diags:?}"
    );
}

// `post_while_bare` retains an existing dynamic-reference diagnostic gap and is
// deliberately kept outside this pre-test loop regression assertion.
#[test]
fn diagnostics_loop_assignment_narrowing_respects_evaluation_order() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("loop_assignment.rb");
    let source = r#"class LoopAssignmentEntry
  def name = "entry"
end

class LoopAssignmentSource
  #: (bool) -> LoopAssignmentEntry?
  def next_entry(flag)
    @calls = (@calls || 0) + 1
    flag ? LoopAssignmentEntry.new : nil
  end

  def always_entry
    @calls = (@calls || 0) + 1
    LoopAssignmentEntry.new
  end
end

class LoopAssignmentDiagnostics
  def while_single(source, flag)
    entry = nil
    while (entry = source.next_entry(flag))
      entry.name
    end
  end

  def while_nested(source, flag)
    entry = nil
    while ((entry = source.next_entry(flag)))
      entry.name
    end
  end

  def while_bare(source, flag)
    entry = nil
    while entry = source.next_entry(flag)
      entry.name
    end
  end

  def while_body_reentry(source, flag)
    entry = nil
    while (entry = source.next_entry(flag))
      entry.name
      entry = nil
      entry.name
    end
  end

  def while_unreachable_body()
    while (entry = nil)
      entry.name
    end
    entry.name
  end

  def until_single()
    until (entry = nil)
      entry.name
      break
    end
  end

  def until_bare()
    until entry = nil
      entry.name
      break
    end
  end

  def until_dynamic(source, flag)
    until (entry = source.next_entry(flag))
      entry.name
      break
    end
  end

  def sequence_unrelated()
    while (entry = nil; true)
      entry.name
      break
    end
  end

  def post_while_single(source, flag)
    entry = nil
    begin
      entry.name
    end while (entry = source.next_entry(flag))
  end

  def post_while_bare(source, flag)
    entry = nil
    begin
      entry.name
    end while entry = source.next_entry(flag)
  end

  def post_while_keeps_existing_value(source)
    entry = LoopAssignmentEntry.new
    begin
      entry.name
    end while (entry = source.always_entry)
  end

  def post_until_single()
    entry = nil
    begin
      entry.name
    end until (entry = nil)
  end

  def post_until_truthy()
    entry = nil
    begin
      entry.name
    end until (entry = LoopAssignmentEntry.new)
  end

  def post_until_bare()
    entry = nil
    begin
      entry.name
    end until entry = nil
  end
end

probe = LoopAssignmentDiagnostics.new
source = LoopAssignmentSource.new
probe.while_single(source, true)
probe.while_nested(source, true)
probe.while_bare(source, true)
probe.while_body_reentry(source, true)
probe.while_unreachable_body
probe.until_single
probe.until_bare
probe.until_dynamic(source, false)
probe.sequence_unrelated
probe.post_while_single(source, true)
probe.post_while_bare(source, true)
probe.post_while_keeps_existing_value(source)
probe.post_until_single
probe.post_until_bare
probe.post_until_truthy
"#;
    fs::write(&rb_file, source).expect("failed to write Ruby source");

    let output = tyda_bin()
        .current_dir(dir.path())
        .arg("--diagnostics")
        .arg(&rb_file)
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic should be JSON"))
        .collect();
    let nil_name_lines: Vec<usize> = diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic["code"] == "missing_method"
                && diagnostic["unresolved_method"] == "NilClass#name"
        })
        .map(|diagnostic| {
            usize::try_from(
                diagnostic["line"]
                    .as_u64()
                    .expect("line should be an integer"),
            )
            .expect("line should fit usize")
        })
        .collect();
    let call_line = |method_name: &str, call_index: usize| {
        let marker = format!("  def {method_name}(");
        let method_start = source
            .find(&marker)
            .expect("method definition should exist");
        let call_offset = source[method_start..]
            .match_indices("entry.name")
            .nth(call_index)
            .map(|(offset, _)| method_start + offset)
            .expect("method body should call entry.name");
        source[..call_offset]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1
    };
    let expected_warning_lines = [
        ("until_single", 0),
        ("until_bare", 0),
        ("until_dynamic", 0),
        ("sequence_unrelated", 0),
        ("post_while_single", 0),
        ("post_until_single", 0),
        ("post_until_bare", 0),
        ("post_until_truthy", 0),
        ("while_body_reentry", 1),
        ("while_unreachable_body", 1),
    ]
    .map(|(method_name, call_index)| call_line(method_name, call_index));

    for expected_line in expected_warning_lines {
        assert!(
            nil_name_lines.contains(&expected_line),
            "expected NilClass#name at line {expected_line}: {diagnostics:?}"
        );
    }

    for method_name in [
        "while_single",
        "while_nested",
        "while_bare",
        "while_body_reentry",
        "while_unreachable_body",
        "post_while_keeps_existing_value",
    ] {
        let line = call_line(method_name, 0);
        assert!(
            !nil_name_lines.contains(&line),
            "did not expect NilClass#name at line {line}: {diagnostics:?}"
        );
    }
}

#[test]
fn when_with_class_from_later_file_does_not_leak_other_arguments() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a_formatter.rb"),
        "module Formatter\n  def link(project)\n    project.archived?\n  end\n\n  def format_object(object)\n    case object\n    when Integer\n      1\n    when LaterModel\n      link(object)\n    end\n  end\n\n  def calls\n    format_object(1)\n    format_object(LaterModel.new)\n  end\nend\n",
    )
    .expect("failed to write formatter");
    fs::write(
        dir.path().join("b_later_model.rb"),
        "class LaterModel\n  def archived? = false\nend\n",
    )
    .expect("failed to write model");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let link = stdout
        .lines()
        .find(|line| line.contains("def link:"))
        .unwrap_or_else(|| panic!("expected link signature, got: {stdout}"));
    assert!(
        !link.contains("Integer"),
        "the `when Integer` branch must not reach link: {link}"
    );
}

// The CLI analyzes each file without the others, so an explicit receiver whose class is defined
// in another file must not resolve to the private `Kernel#load`.
#[test]
fn singleton_method_in_another_file_does_not_resolve_to_private_kernel() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a_spec.rb"),
        "class LoadSpec\n  def self.load(path) = new\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b_vendor.rb"),
        "class LoadVendor\n  def add(path)\n    LoadSpec.load(path)\n  end\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("c_driver.rb"),
        "module LoadDriver\n  module_function\n\n  def load(conf) = [1, \"a\"]\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("d_player.rb"),
        concat!(
            "class LoadPlayer\n",
            "  def initialize(conf)\n",
            "    @video, @audio = LoadDriver.load(conf)\n",
            "  end\n",
            "\n",
            "  def video = @video\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("def add: (untyped path) -> LoadSpec\n"),
        "singleton load in another file must resolve to LoadSpec: {stdout}"
    );
    assert!(
        stdout.contains("def video: -> 1\n"),
        "a destructured module_function load in another file must resolve to it: {stdout}"
    );
}

// A scope defined in a concern's `included` block returns a relation of the model that a
// class in another file calls it on.
#[test]
fn concern_scope_resolves_to_includer_across_files() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let models = dir.path().join("app/models");
    fs::create_dir_all(models.join("concerns")).expect("failed to create dirs");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("failed to write");
    fs::write(
        models.join("application_record.rb"),
        "class ApplicationRecord < ActiveRecord::Base\n  self.abstract_class = true\nend\n",
    )
    .expect("failed to write");
    fs::write(
        models.join("concerns/has_status.rb"),
        concat!(
            "module HasStatus\n",
            "  extend ActiveSupport::Concern\n",
            "  included do\n",
            "    scope :failed, -> { where(status: 2) }\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write");
    fs::write(
        models.join("pipeline.rb"),
        "class Pipeline < ApplicationRecord\n  include HasStatus\nend\n",
    )
    .expect("failed to write");
    fs::write(
        models.join("report.rb"),
        "class Report\n  def self.failed_pipelines = Pipeline.failed\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(
        rbs.contains("def self.failed_pipelines: -> ActiveRecord::Relation[Pipeline]"),
        "a concern scope called on a model in another file must return its relation: {rbs}"
    );
}

// `normalize_value_for` types its `name` parameter, but `value` must stay bound to the callers
// in other files.
#[test]
fn normalize_value_for_binds_value_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let models = dir.path().join("app/models");
    fs::create_dir_all(&models).expect("failed to create dirs");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("failed to write");
    fs::write(
        models.join("post.rb"),
        "class Post < ApplicationRecord\n  normalizes :title, with: ->(title) { title.strip }\nend\n",
    )
    .expect("failed to write");
    fs::write(
        models.join("post_titles.rb"),
        "class PostTitles\n  def normalized = Post.normalize_value_for(:title, \" a \")\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(
        rbs.contains("def normalized: -> String"),
        "normalize_value_for must return the normalizer result for the caller's value: {rbs}"
    );
}

// The CLI keeps `file.read(len)` on a parameter as a call without arguments in its first pass.
// It types such bodies again with the callers' types, so these match the full path
// (`ruby/control/loops.md`, `ruby/method/call_return.md`).
#[test]
fn io_read_through_parameters_matches_the_full_path() {
    let render = |source: &str| {
        let dir = tempfile::tempdir().expect("failed to create tempdir");
        fs::write(dir.path().join("source.rb"), source).expect("failed to write source");
        let output = tyda_bin()
            .arg(dir.path().to_str().unwrap())
            .output()
            .expect("failed to run");
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    let yielded = render(concat!(
        "class YieldReadParts\n",
        "  def each_part(file, len)\n",
        "    while len > 0\n",
        "      part = file.read(len)\n",
        "      break unless part\n",
        "      len -= part.length\n",
        "      yield part\n",
        "    end\n",
        "  end\n",
        "\n",
        "  def run\n",
        "    each_part(File.open(\"x\"), 3) { |part| part }\n",
        "  end\n",
        "end\n",
    ));
    assert!(
        yielded.contains("def each_part: (File file, Integer len) { (String) -> untyped } -> nil"),
        "yield after break unless: {yielded}"
    );

    let read = render(concat!(
        "class ReadLength\n",
        "  def read_part(file, len)\n",
        "    file.read(len)\n",
        "  end\n",
        "\n",
        "  def run\n",
        "    read_part(File.open(\"x\"), 3)\n",
        "  end\n",
        "end\n",
    ));
    assert!(
        read.contains("def read_part: (File file, Integer len) -> String?\n"),
        "IO#read through a parameter: {read}"
    );
}

// The CLI keeps a call on a parameter without its block in its first pass. It types such bodies
// again with the callers' types, so these match the full path
// (`ruby/method/param_receiver_method_ref.md`), also when the callers are in another file.
#[test]
fn block_calls_on_parameters_match_the_full_path() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("block_on_param.rb"),
        concat!(
            "class BlockOnParam\n",
            "  def bump(xs) = xs.map { |x| x + 1 }\n",
            "  def visit(xs) = xs.each { |x| x }\n",
            "  def add(a, b) = a + b\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("caller.rb"),
        concat!(
            "BlockOnParam.new.bump([1])\n",
            "BlockOnParam.new.visit([1])\n",
            "BlockOnParam.new.add(1, 2)\n",
        ),
    )
    .expect("failed to write caller");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    for expected in [
        "def bump: (Array[Integer] xs) -> Array[Integer]\n",
        "def visit: (Array[Integer] xs) -> Array[Integer]\n",
        "def add: (Integer a, Integer b) -> Integer\n",
    ] {
        assert!(rbs.contains(expected), "missing {expected:?}: {rbs}");
    }
}

/// Cross-file relation chains resolve in the merged registry after the engines finish, so
/// that registry must apply the project's Rails version like the engine does.
#[test]
fn deferred_relation_methods_follow_the_project_rails_version() {
    fn render_query(rails_version: &str) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("write Gemfile");
        fs::write(
            dir.path().join("Gemfile.lock"),
            format!("GEM\n  specs:\n    rails ({rails_version})\n"),
        )
        .expect("write Gemfile.lock");
        let models = dir.path().join("app").join("models");
        let services = dir.path().join("app").join("services");
        fs::create_dir_all(&models).expect("models dir");
        fs::create_dir_all(&services).expect("services dir");
        fs::write(
            models.join("application_record.rb"),
            "class ApplicationRecord < ActiveRecord::Base\nend\n",
        )
        .expect("write application_record");
        fs::write(
            models.join("post.rb"),
            "class Post < ApplicationRecord\n  def self.published = where(id: 1)\nend\n",
        )
        .expect("write post");
        fs::write(
            services.join("finder.rb"),
            "class Finder\n  def self.scope = Post.published\nend\n",
        )
        .expect("write finder");
        fs::write(
            services.join("query.rb"),
            "class Query\n  def reselected = Finder.scope.reselect(:id)\n  def combined = Finder.scope.and(Post.all)\n  def ordered = Finder.scope.order(:id)\nend\n",
        )
        .expect("write query");
        let output = tyda_bin()
            .current_dir(dir.path())
            .arg("app")
            .output()
            .expect("failed to run");
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    let relation = "-> ActiveRecord::Relation[Post]";
    let rails_6_1 = render_query("6.1.0");
    assert!(
        rails_6_1.contains(&format!("def reselected: {relation}")),
        "{rails_6_1}"
    );
    assert!(
        rails_6_1.contains(&format!("def combined: {relation}")),
        "{rails_6_1}"
    );

    // `reselect` is 6.0+ and `and` is 6.1+; `order` is available in every version.
    let rails_5_2 = render_query("5.2.0");
    assert!(
        rails_5_2.contains("def reselected: -> untyped"),
        "{rails_5_2}"
    );
    assert!(
        rails_5_2.contains("def combined: -> untyped"),
        "{rails_5_2}"
    );
    assert!(
        rails_5_2.contains(&format!("def ordered: {relation}")),
        "{rails_5_2}"
    );
}

/// Records delegation (`length` on an association proxy) must also apply when the merged
/// registry resolves a cross-file call after the engines finish.
#[test]
fn deferred_relation_calls_delegate_to_records() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("write Gemfile");
    let models = dir.path().join("app").join("models");
    fs::create_dir_all(&models).expect("models dir");
    fs::write(
        models.join("application_record.rb"),
        "class ApplicationRecord < ActiveRecord::Base\nend\n",
    )
    .expect("write application_record");
    fs::write(
        models.join("post.rb"),
        "class Post < ApplicationRecord\n  has_many :attestations\nend\n",
    )
    .expect("write post");
    fs::write(
        models.join("attestation.rb"),
        "class Attestation < ApplicationRecord\n  belongs_to :post\nend\n",
    )
    .expect("write attestation");
    fs::write(
        models.join("other.rb"),
        "class Other\n  def count = Post.new.attestations.length\nend\n",
    )
    .expect("write other");
    let output = tyda_bin()
        .current_dir(dir.path())
        .arg("app")
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("def count: -> Integer"), "{stdout}");
}

/// A `belongs_to` declaration stays visible when the schema already provides the
/// foreign-key reader: the source method replaces the generated one when files merge.
#[test]
fn association_declarations_replace_schema_foreign_key_readers() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("write Gemfile");
    let db = dir.path().join("db");
    let models = dir.path().join("app").join("models").join("achievements");
    fs::create_dir_all(&db).expect("db dir");
    fs::create_dir_all(&models).expect("models dir");
    fs::write(
        db.join("structure.sql"),
        "CREATE TABLE achievements (\n    id bigint NOT NULL\n);\nCREATE TABLE user_achievements (\n    id bigint NOT NULL,\n    achievement_id bigint NOT NULL\n);\nALTER TABLE ONLY user_achievements\n    ADD CONSTRAINT fk_rails_1 FOREIGN KEY (achievement_id) REFERENCES achievements(id);\n",
    )
    .expect("write structure.sql");
    fs::write(
        models.join("achievement.rb"),
        "module Achievements\n  class Achievement < ApplicationRecord\n  end\nend\n",
    )
    .expect("write achievement");
    fs::write(
        models.join("user_achievement.rb"),
        "module Achievements\n  class UserAchievement < ApplicationRecord\n    belongs_to :achievement\n  end\nend\n",
    )
    .expect("write user_achievement");
    let output = tyda_bin()
        .current_dir(dir.path())
        .arg("app")
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("def achievement: -> Achievements::Achievement"),
        "{stdout}"
    );
    assert!(stdout.contains("def achievement=:"), "{stdout}");
}

#[test]
fn diagnostics_keyword_hash_read_interpolating_a_constant_is_not_nil() {
    // A keyword hash read in a value interpolating a constant, followed by a block call,
    // once reported `NilClass#[]`.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let rb_file = dir.path().join("card.rb");
    fs::write(
        &rb_file,
        "class Card\n  def item_link(**options)\n    options[:class] = \"#{options[:class]} #{ITEM}\"\n    wrap do\n      link(**options)\n    end\n  end\n  ITEM = \"a\"\nend\n",
    )
    .expect("failed to write");

    let output = tyda_bin()
        .arg("--diagnostics")
        .arg(rb_file.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("NilClass"), "got: {stdout}");
}

/// A range whose end is a parameter keeps its element type once the callers are known.
#[test]
fn range_with_parameter_end_keeps_element_type_in_a_single_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("source.rb"),
        concat!(
            "class RangeEachReturn\n",
            "  def run(limit) = (1..limit).each { |i| i }\n",
            "end\n",
            "\n",
            "RangeEachReturn.new.run(3)\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(
        rbs.contains("def run: (Integer limit) -> Range[Integer]\n"),
        "got: {rbs}"
    );
}

// Each file is analyzed alone, so `Ctx` inside `module Core` names the `Core::Ctx` another file
// declares, as the scenario runner resolves it (`ruby/variable/constant_resolution.md`).
#[test]
fn namespace_constant_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("ctx.rb"),
        concat!(
            "module Core\n",
            "  class Ctx\n",
            "    def initialize(src) = @src = src\n",
            "    def src = @src\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("user.rb"),
        concat!(
            "module Core\n",
            "  class User\n",
            "    def make = Ctx.new(\"q\").src\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(
        rbs.contains("def initialize: (String src) -> void\n"),
        "got: {rbs}"
    );
    assert!(rbs.contains("def make: -> String\n"), "got: {rbs}");
}

// `::Tool` names the top-level module even inside `module Core`, which also has a `Tool`.
#[test]
fn absolute_constant_skips_nested_name_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("core_tool.rb"),
        "module Core\n  module Tool\n    def self.t = 1\n  end\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("tool.rb"),
        "module Tool\n  def self.t = \"s\"\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("user.rb"),
        concat!(
            "module Core\n",
            "  class User\n",
            "    def top = ::Tool.t\n",
            "    def nested = Tool.t\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(rbs.contains("def top: -> \"s\"\n"), "got: {rbs}");
    assert!(rbs.contains("def nested: -> 1\n"), "got: {rbs}");
}

// `ctx` is still a reference when `user.rb` is analyzed alone, so `get(2)` is typed again once
// the other files are merged, as the scenario runner types it (`ruby/method/call_return.md`).
#[test]
fn call_with_arguments_on_method_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("ctx.rb"),
        "class Ctx\n  def self.make = new\n  def get(x) = [x]\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("user.rb"),
        concat!(
            "class User\n",
            "  def ctx = Ctx.make\n",
            "  def value = ctx.get(2)\n",
            "  def direct = Ctx.make.get(2)\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(rbs.contains("def value: -> [2]\n"), "got: {rbs}");
    assert!(rbs.contains("def direct: -> [2]\n"), "got: {rbs}");
}

// `Source` names `Bundler::Source` from another file, and `Source::Rubygems` its nested class.
#[test]
fn nested_path_under_namespace_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("source.rb"),
        "module Bundler\n  class Source\n    class Rubygems < Source\n    end\n  end\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("source_list.rb"),
        "module Bundler\n  class SourceList\n    def source_class = Source::Rubygems\n  end\nend\n",
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(
        rbs.contains("def source_class: -> singleton(Bundler::Source::Rubygems)\n"),
        "got: {rbs}"
    );
}

// The enum values come from a method in another file, and a relation of the model in a
// third file reaches the generated scope.
#[test]
fn enum_from_method_and_relation_scope_across_files() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("write Gemfile");
    let files = [
        (
            "base.rb",
            "class ActiveRecord::Base; end\nclass ApplicationRecord < ActiveRecord::Base; end\n",
        ),
        (
            "enums.rb",
            "module PipelineEnums\n  def self.sources\n    { push: 1, external: 6 }\n  end\nend\n",
        ),
        (
            "pipeline.rb",
            "class Pipeline < ApplicationRecord\n  enum :source, PipelineEnums.sources\nend\n",
        ),
        (
            "project.rb",
            concat!(
                "class Project < ApplicationRecord\n",
                "  has_many :pipelines\n",
                "  def external_pipelines = pipelines.external\n",
                "end\n",
            ),
        ),
    ];
    for (name, source) in files {
        fs::write(dir.path().join(name), source).expect("failed to write source");
    }
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(
        rbs.contains("  def self.external: -> ActiveRecord::Relation[Pipeline]\n"),
        "{rbs}"
    );
    assert!(
        rbs.contains("  def external_pipelines: -> ActiveRecord::Relation[Pipeline]\n"),
        "{rbs}"
    );
}

// A scope chain from another file ends in `find_by`, so the value may be nil; `nil?` on it is
// a `bool`, not the `false` of `Object#nil?`.
#[test]
fn nil_predicate_on_a_nilable_scope_chain_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "gem \"rails\"\n").expect("write Gemfile");
    fs::write(
        dir.path().join("act.rb"),
        concat!(
            "class ActiveRecord::Base; end\n",
            "class ApplicationRecord < ActiveRecord::Base; end\n",
            "class Act < ApplicationRecord\n",
            "  scope :recent, -> { order(:id) }\n",
            "  scope :upto, ->(v) { where(v: v) }\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("dv.rb"),
        concat!(
            "class Dv\n",
            "  def action = Act.recent.upto(1).find_by(d: 1)\n",
            "  def none? = action.nil?\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(rbs.contains("  def action: -> Act?\n"), "{rbs}");
    assert!(rbs.contains("  def none?: -> bool\n"), "{rbs}");
}

// `NES::FPS` names a value constant in another file, not a class.
#[test]
fn constant_aliasing_a_value_constant_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("nes.rb"),
        "module Opt\n  class NES\n    FPS = 60\n  end\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("video.rb"),
        "module Opt\n  class Video\n    MAX_FPS = NES::FPS\n  end\nend\n",
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(rbs.contains("  MAX_FPS: 60\n"), "{rbs}");
}

// `f ? AST.create(nil) : nil` keeps the call to another file as a union member of the ivar.
#[test]
fn reader_of_ivar_with_call_to_another_file_in_union() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("ast.rb"),
        "class AST\n  def self.create(raw) = SigFuncType.new(raw)\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("sig.rb"),
        concat!(
            "class AST\n",
            "  class SigFuncType\n",
            "    attr_reader :blk\n",
            "    def initialize(raw) = @blk = raw ? AST.create(nil) : nil\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(
        rbs.contains("def blk: -> AST::SigFuncType?\n"),
        "the reader resolves the deferred union member after the merge: {rbs}"
    );
}

// The reader's `@src` belongs to `Ctx`; the caller in another file reads it through the reader.
#[test]
fn ivar_reader_return_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("ctx.rb"),
        concat!(
            "class Ctx\n",
            "  def initialize(src) = @src = src\n",
            "  def raw = @src\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("user.rb"),
        "class User\n  def make = Ctx.new(\"q\").raw\nend\n",
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let rbs = String::from_utf8_lossy(&output.stdout);
    assert!(rbs.contains("def make: -> String\n"), "got: {rbs}");
}

/// A base class stores an `initialize` argument in an ivar, and each subclass in its own
/// file passes that ivar back to its own constructor (the List / Context / Instance classes
/// of the twilio-ruby gem).
fn write_inherited_ivar_subclasses(dir: &std::path::Path, count: usize) {
    fs::write(dir.join("Gemfile"), "").expect("failed to write Gemfile");
    fs::write(
        dir.join("base.rb"),
        "class Base\n  def initialize(version)\n    @version = version\n  end\nend\n",
    )
    .expect("failed to write base");
    for i in 0..count {
        fs::write(
            dir.join(format!("x{i}.rb")),
            format!(
                concat!(
                    "class X{i} < Base\n",
                    "  def initialize(version)\n",
                    "    super(version)\n",
                    "  end\n",
                    "  def dup = X{i}.new(@version)\n",
                    "  def op = @version.op\n",
                    "end\n",
                ),
                i = i
            ),
        )
        .expect("failed to write subclass");
    }
}

/// The `merge` phase time the CLI reports on stderr. It leaves out stdlib loading and file
/// reading, whose cost differs a lot between machines (a cold first run on Windows CI).
fn cli_merge_seconds(dir: &std::path::Path) -> f64 {
    let output = tyda_bin()
        .arg(dir.to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let seconds = stderr
        .split("merge ")
        .nth(1)
        .and_then(|rest| rest.split('s').next())
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or_else(|| panic!("no merge time in the summary: {stderr}"));
    seconds.max(0.002)
}

#[test]
fn known_issue_inherited_ivar_across_files_grows_quadratically() {
    let small = tempfile::tempdir().expect("failed to create tempdir");
    let large = tempfile::tempdir().expect("failed to create tempdir");
    write_inherited_ivar_subclasses(small.path(), 100);
    write_inherited_ivar_subclasses(large.path(), 800);
    let small_merge = (0..3)
        .map(|_| cli_merge_seconds(small.path()))
        .fold(f64::INFINITY, f64::min);
    let large_merge = cli_merge_seconds(large.path());
    let ratio = large_merge / small_merge;
    // Known issue: `@version` in `Base` becomes a union of one parameter reference per
    // subclass, and each method slot walks it again, so with 8x the files the merge phase
    // takes about 15x (Windows CI) to 50x the time (twilio-ruby takes 44s). Linear growth
    // stays at or below 8x, because the per-file cost only lowers the ratio.
    assert!(
        ratio > 12.0,
        "known issue fixed (merge ratio {ratio:.1}, {small_merge:.3}s -> {large_merge:.3}s); \
         add a bounded-time check instead"
    );
}

/// Whether the CLI finishes analyzing `dir` within `limit`; the process is killed otherwise.
fn finishes_within(dir: &std::path::Path, limit: std::time::Duration) -> bool {
    let mut child = tyda_bin()
        .arg(dir.to_str().unwrap())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("failed to run");
    let deadline = std::time::Instant::now() + limit;
    let mut finished = false;
    while std::time::Instant::now() < deadline {
        if child.try_wait().expect("failed to wait").is_some() {
            finished = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    finished
}

#[test]
fn mutual_recursion_through_safe_navigation_finishes() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "").expect("failed to write Gemfile");
    fs::write(
        dir.path().join("b.rb"),
        concat!(
            "class B\n",
            "  def r(t)\n",
            "    t ? s(t)&.x : o.x(t)\n",
            "  end\n",
            "  def s(t)\n",
            "    o.x(t)\n",
            "    t ? s(t)&.y : r(t)\n",
            "  end\n",
            "  def o = 1\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    // The shape of steep `lib/steep/interface/builder.rb`.
    assert!(finishes_within(
        dir.path(),
        std::time::Duration::from_secs(5)
    ));
}

#[test]
fn narrowed_ivar_reading_callers_own_ivars_finishes() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "").expect("failed to write Gemfile");
    fs::write(
        dir.path().join("s.rb"),
        concat!(
            "class S\n",
            "  def initialize(params)\n",
            "    @user = params.delete(:user)\n",
            "  end\n",
            "  def m\n",
            "    if (x = @user.foo)\n",
            "      x\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(dir.path().join("a.rb"), "S.new(user: @user, n: 1)\n").expect("failed to write a");
    fs::write(dir.path().join("b.rb"), "S.new(user: @user)\n").expect("failed to write b");
    fs::write(
        dir.path().join("c.rb"),
        "def self.c(user)\n  S.new(user: user)\nend\n",
    )
    .expect("failed to write c");
    // The shape of gitlab `Users::UpdateService#synced_attributes`: the stored `@user` reads
    // `params`, whose callers pass their own `@user`, so each re-resolution of the narrowed
    // ivar unfolds it again and the type doubles at each level.
    assert!(finishes_within(
        dir.path(),
        std::time::Duration::from_secs(5)
    ));
}

#[test]
fn known_issue_singleton_calling_same_named_instance_method_does_not_finish() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(dir.path().join("Gemfile"), "").expect("failed to write Gemfile");
    fs::write(
        dir.path().join("s.rb"),
        concat!(
            "class S\n",
            "  def self.m(d)\n",
            "    new.m(d)\n",
            "  end\n",
            "  def m(d)\n",
            "    if d\n",
            "      v = m(d)\n",
            "      v = v.dup if d\n",
            "      [v, v]\n",
            "    else\n",
            "      bar\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    // Known issue: the return reference of `m` is tried as both the instance and the
    // singleton method, and once the type is too large for the memo the cycle is not
    // detected, so the type doubles at each level until memory runs out (honeybadger
    // `Honeybadger::Util::Sanitizer`). The limit is short because memory keeps growing.
    assert!(
        !finishes_within(dir.path(), std::time::Duration::from_secs(2)),
        "known issue fixed; drop this check and assert the analysis finishes"
    );
}

#[test]
fn known_issue_recursion_passing_its_block_overflows_the_stack() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("w.rb"),
        concat!(
            "class W\n",
            "  def walk(i, &block)\n",
            "    yield i\n",
            "    walk(i - 1, &block)\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().join("w.rb").to_str().unwrap())
        .output()
        .expect("failed to run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Known issue: a method that yields and passes its block to a recursive call of itself
    // crashes the CLI with a stack overflow (sass `Sass::Util#lcs_backtrace`). The same
    // method outside a class is analyzed fine. It should render `walk` without crashing.
    assert!(
        !output.status.success() && stderr.contains("overflowed its stack"),
        "known issue fixed; drop this check and assert `def walk` is rendered: {stderr}"
    );
}

#[test]
fn constant_alias_of_an_array_from_another_file_is_its_value() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a.rb"),
        concat!(
            "module Haml\n",
            "  module Preserver\n",
            "    TAGS = %w[a b].freeze\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b.rb"),
        concat!(
            "module Haml\n",
            "  module Helpers\n",
            "    PRESERVE = Preserver::TAGS\n",
            "    def find(tags = PRESERVE) = tags\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `PRESERVE` holds the array from `Preserver::TAGS` in another file, as in a single file.
    assert!(
        stdout.contains("  def find: (?Array[String] tags) -> Array[String]\n"),
        "{stdout}"
    );
}

#[test]
fn singleton_method_from_another_file_wins_over_a_module_method() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a.rb"),
        concat!(
            "module Rouge\n",
            "  module Lexers\n",
            "    class Javascript\n",
            "      def self.constants\n",
            "        @constants ||= Set.new %w(true false)\n",
            "      end\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b.rb"),
        concat!(
            "module Rouge\n",
            "  module Lexers\n",
            "    class Livescript\n",
            "      def self.constants\n",
            "        @constants ||= Javascript.constants + %w(yes)\n",
            "      end\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `Javascript.constants` calls the singleton method a.rb defines, not `Module#constants`.
    assert!(
        stdout.contains("  def self.constants: -> Set[\"false\" | \"true\" | \"yes\"]\n"),
        "Livescript.constants does not use Javascript.constants: {stdout}"
    );
}

#[test]
fn array_constant_from_another_file_is_not_a_class() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("env.rb"),
        "module Spring\n  IGNORE_SIGNALS = %w(INT QUIT)\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("server.rb"),
        concat!(
            "module Spring\n",
            "  class Server\n",
            "    def ignore_signals\n",
            "      IGNORE_SIGNALS.each { |sig| sig }\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `IGNORE_SIGNALS` holds an array from another file. A single file keeps the tuple
    // `["INT", "QUIT"]`; the CLI reads the value once the merge sees it, widened.
    assert!(
        stdout.contains("  def ignore_signals: -> Array[String]\n"),
        "{stdout}"
    );
}

#[test]
fn constant_of_a_superclass_in_a_later_file_is_fully_qualified() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a.rb"),
        concat!(
            "module Ca\n",
            "  class Mysql < Abstract\n",
            "    def version = Version.new\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b.rb"),
        concat!(
            "module Ca\n",
            "  class Abstract\n",
            "    class Version\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `Version` is found through the superclass, defined in a later file. RBS cannot resolve
    // the short name from the compact `class Ca::Mysql`.
    assert!(
        stdout.contains("  def version: -> Ca::Abstract::Version\n"),
        "{stdout}"
    );
}

#[test]
fn constant_of_an_included_module_in_a_later_file_is_fully_qualified() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a.rb"),
        concat!(
            "module Ad\n",
            "  class Parser\n",
            "    include Ad::Nodes\n",
            "    def group = Group.new\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b.rb"),
        concat!(
            "module Ad\n",
            "  module Nodes\n",
            "    class Group\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `Group` is found through the included module, defined in a later file.
    assert!(
        stdout.contains("  def group: -> Ad::Nodes::Group\n"),
        "{stdout}"
    );
}

#[test]
fn class_alias_constant_from_another_file_is_fully_qualified() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a.rb"),
        concat!(
            "module Ar\n",
            "  module Attrs\n",
            "    class Attr\n",
            "    end\n",
            "  end\n",
            "  Attr = Attrs::Attr\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b.rb"),
        concat!(
            "module Ar\n",
            "  module Nodes\n",
            "    class Alias\n",
            "      def build = Attr.new\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `Attr` is the alias `Ar::Attr` of `Ar::Attrs::Attr`, read from another file.
    assert!(
        stdout.contains("  def build: -> Ar::Attrs::Attr\n"),
        "{stdout}"
    );
}

#[test]
fn value_constant_from_a_later_file_is_not_a_class() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a.rb"),
        concat!(
            "module Nr\n",
            "  module Tracer\n",
            "    UNKNOWN = Nr::UNKNOWN\n",
            "    def self.metric(product = UNKNOWN) = product\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b.rb"),
        concat!("module Nr\n", "  UNKNOWN = \"Unknown\"\n", "end\n",),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `Nr::UNKNOWN` is a String constant defined in a later file, not a class.
    assert!(
        stdout.contains("  def self.metric: (?String product) -> String\n"),
        "{stdout}"
    );
}

// A class macro defined in one file and called in another reaches the caller after the
// per-file registries merge: its static mixins become known and a macro that defines
// methods Tyda does not replay leaves the caller open.
#[test]
fn diagnostics_apply_class_macros_defined_in_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("acts_as_tagged.rb"),
        concat!(
            "module ActsAsTagged\n",
            "  def self.included(base)\n",
            "    base.extend ClassMethods\n",
            "  end\n",
            "  module ClassMethods\n",
            "    def acts_as_tagged\n",
            "      send :include, InstanceMethods\n",
            "    end\n",
            "    def acts_as_open\n",
            "      class_eval do\n",
            "        attr_reader :opened\n",
            "      end\n",
            "    end\n",
            "  end\n",
            "  module InstanceMethods\n",
            "    def tags = [1]\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write macro file");
    fs::write(
        dir.path().join("post.rb"),
        concat!(
            "class Post\n",
            "  include ActsAsTagged\n",
            "  acts_as_tagged\n",
            "end\n",
            "class Note\n",
            "  include ActsAsTagged\n",
            "  acts_as_open\n",
            "end\n",
            "class Reader\n",
            "  def tags = Post.new.tags\n",
            "  def missing = Post.new.not_there\n",
            "  def opened = Note.new.opened\n",
            "end\n",
        ),
    )
    .expect("failed to write caller file");

    let output = tyda_bin()
        .current_dir(dir.path())
        .arg("--diagnostics")
        .arg(".")
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let missing: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|diagnostic| diagnostic["code"] == "missing_method")
        .filter_map(|diagnostic| diagnostic["unresolved_method"].as_str().map(String::from))
        .collect();
    assert_eq!(missing, ["Post#not_there"], "{stdout}");
}

// A mixin call on a constant that another file defines, written in a method body or a
// block, is resolved after the per-file registries merge.
#[test]
fn diagnostics_apply_constant_mixins_on_classes_from_another_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("models.rb"),
        concat!(
            "class Base\n",
            "end\n",
            "class Query < Base\n",
            "  def label = l(:name)\n",
            "  def missing = nope\n",
            "end\n",
            "class Report\n",
            "  def title = heading\n",
            "end\n",
        ),
    )
    .expect("failed to write model file");
    fs::write(
        dir.path().join("setup.rb"),
        concat!(
            "module App\n",
            "  module Translation\n",
            "    def l(key) = key.to_s\n",
            "  end\n",
            "  module Headings\n",
            "    def heading = \"title\"\n",
            "  end\n",
            "  module Preparation\n",
            "    def self.prepare\n",
            "      Base.include App::Translation\n",
            "    end\n",
            "  end\n",
            "end\n",
            "[1].each do\n",
            "  Report.send(:include, App::Headings)\n",
            "end\n",
        ),
    )
    .expect("failed to write setup file");

    let output = tyda_bin()
        .current_dir(dir.path())
        .arg("--diagnostics")
        .arg(".")
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let missing: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|diagnostic| diagnostic["code"] == "missing_method")
        .filter_map(|diagnostic| diagnostic["unresolved_method"].as_str().map(String::from))
        .collect();
    assert_eq!(missing, ["Query#nope"], "{stdout}");
}

// A model's body can serialize a column or redefine its reader. A read in another file waits
// for the merged definition instead of taking the schema type.
#[test]
fn read_in_another_file_sees_serialize_and_reader_override() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            concat!(
                "ActiveRecord::Schema[7.1].define(version: 1) do\n",
                "  create_table \"repositories\" do |t|\n",
                "    t.string \"type\"\n",
                "    t.text \"extra_info\"\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/repository.rb",
            concat!(
                "class Repository < ApplicationRecord\n",
                "  serialize :extra_info\n",
                "\n",
                "  def extra_info\n",
                "    h = read_attribute(:extra_info)\n",
                "    h.is_a?(Hash) ? h : nil\n",
                "  end\n",
                "  def local_info = extra_info\n",
                "end\n",
            ),
        ),
        (
            "app/models/repository/fossil.rb",
            "class Repository::Fossil < Repository\n  def own_info = extra_info\nend\n",
        ),
        (
            "app/services/repository_reader.rb",
            "class RepositoryReader\n  def info = Repository.new.extra_info\nend\n",
        ),
    ]);
    for line in [
        "  def extra_info: -> Hash[untyped, untyped]?\n",
        "  def local_info: -> Hash[untyped, untyped]?\n",
        "  def own_info: -> Hash[untyped, untyped]?\n",
        "  def info: -> Hash[untyped, untyped]?\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

// Only a column the model's body may replace waits for the merged definition. One the body
// only validates keeps the schema type, and so does one a call names without replacing it.
#[test]
fn read_in_another_file_keeps_columns_the_model_does_not_replace() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            concat!(
                "ActiveRecord::Schema[7.1].define(version: 1) do\n",
                "  create_table \"users\" do |t|\n",
                "    t.string \"email\"\n",
                "    t.string \"nickname\"\n",
                "    t.string \"avatar\"\n",
                "    t.json \"settings\"\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/user.rb",
            concat!(
                "class User < ApplicationRecord\n",
                "  validates :email, presence: true\n",
                "  audited_attribute :nickname\n",
                "  mount_uploader :avatar, AvatarUploader\n",
                "  serialize :settings, type: Hash\n",
                "  def own_email = email\n",
                "  def email=(value)\n",
                "    super(value.strip)\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/services/profile.rb",
            concat!(
                "class Profile\n",
                "  def email = User.new.email\n",
                "  def nickname = User.new.nickname\n",
                "  def avatar = User.new.avatar\n",
                "  def settings = User.new.settings\n",
                "end\n",
            ),
        ),
    ]);
    for line in [
        "  def own_email: -> String?\n",
        "  def email: -> String?\n",
        "  def nickname: -> String?\n",
        "  def avatar: -> untyped\n",
        "  def settings: -> Hash[untyped, untyped]\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn read_in_another_file_takes_a_typed_reader_override_and_the_column_for_an_untyped_one() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            concat!(
                "ActiveRecord::Schema[7.1].define(version: 1) do\n",
                "  create_table \"users\" do |t|\n",
                "    t.string \"name\"\n",
                "    t.string \"nickname\"\n",
                "    t.string \"token\"\n",
                "    t.boolean \"admin\"\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/user.rb",
            concat!(
                "class User < ApplicationRecord\n",
                "  def nickname = name.to_s\n",
                "  def token = Object.const_get(:Vault).call(self[:token])\n",
                "  def admin? = Object.const_get(:Roles).call(self)\n",
                "  def own_nickname = nickname\n",
                "  def own_token = token\n",
                "  def own_admin = admin?\n",
                "end\n",
            ),
        ),
        (
            "app/services/profile.rb",
            concat!(
                "class Profile\n",
                "  def nickname = User.new.nickname\n",
                "  def token = User.new.token\n",
                "  def admin = User.new.admin?\n",
                "end\n",
            ),
        ),
    ]);
    for line in [
        "  def nickname: -> String\n",
        "  def own_token: -> String?\n",
        "  def token: -> String?\n",
        "  def own_admin: -> bool\n",
        "  def admin: -> bool\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

#[test]
fn self_receiver_call_into_another_file_types_the_argument() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a_base.rb"),
        "class Base\n  def label = rand > 0.5 ? \"a\" : nil\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b_child.rb"),
        concat!(
            "class Child < Base\n",
            "  def guarded\n",
            "    measure(self.label) if self.label\n",
            "  end\n",
            "  def measure(value) = value.size\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def measure: (String value) -> Integer\n"),
        "{stdout}"
    );
}

const COMMITS_SCHEMA: (&str, &str) = (
    "db/schema.rb",
    concat!(
        "ActiveRecord::Schema[7.1].define(version: 1) do\n",
        "  create_table \"commits\" do |t|\n",
        "    t.string \"sha\"\n",
        "    t.string \"note\"\n",
        "  end\n",
        "end\n",
    ),
);

// A macro of the model's file that defines other methods leaves the column reader in place,
// and the model's file does not see a concern's macro. A read from another file takes the
// column, as a read in the model's file does.
#[test]
fn read_in_another_file_keeps_columns_a_macro_does_not_replace() {
    let model = (
        "app/models/commit.rb",
        concat!(
            "class MarkdownRecord < ApplicationRecord\n",
            "  self.abstract_class = true\n",
            "  def self.markdown_field(name)\n",
            "    define_method(\"#{name}_html\") { name.to_s }\n",
            "  end\n",
            "end\n",
            "\n",
            "class Commit < MarkdownRecord\n",
            "  include ShaAttribute\n",
            "  sha_attribute :sha\n",
            "  markdown_field :note\n",
            "  def own_sha = sha\n",
            "  def own_note = note\n",
            "end\n",
        ),
    );
    let concern = (
        "app/models/concerns/sha_attribute.rb",
        concat!(
            "module ShaAttribute\n",
            "  extend ActiveSupport::Concern\n",
            "  class_methods do\n",
            "    def sha_attribute(name)\n",
            "      attribute(name, Object.new)\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    );
    let reader = (
        "app/services/reader.rb",
        "class Reader\n  def sha = Commit.new.sha\n  def note = Commit.new.note\nend\n",
    );
    let stdout = render_rails_project(&[COMMITS_SCHEMA, concern, model, reader]);
    for line in [
        "  def own_sha: -> String?\n",
        "  def own_note: -> String?\n",
        "  def sha: -> String?\n",
        "  def note: -> String?\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }

    let with_reader = rails_project_dir(&[COMMITS_SCHEMA, concern, model, reader]);
    let without_reader = rails_project_dir(&[COMMITS_SCHEMA, concern, model]);
    let (with, without) = (
        project_coverage_by_kind(with_reader.path()),
        project_coverage_by_kind(without_reader.path()),
    );
    let added = |field: &str| {
        with["method_call"][field].as_u64().unwrap()
            - without["method_call"][field].as_u64().unwrap()
    };
    assert_eq!(added("typed"), added("total"), "{with}\n{without}");
}

/// A project where `Viewer#show` runs `body`; `Catalog#items` is defined in another file, so a
/// call on it waits for the merge.
fn waiting_block_viewer(body: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a_catalog.rb"),
        concat!(
            "class Catalog\n",
            "  def items = load_items.map(&:to_s)\n",
            "  def load_items = [1, 2]\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b_viewer.rb"),
        format!("class Viewer\n  def keep(list) = list\n  def show\n    {body}\n  end\nend\n"),
    )
    .expect("failed to write source");
    dir
}

// A block call whose receiver waits for another file is walked once when it is an argument,
// as when it is a statement. The argument form adds only the `keep` call.
#[test]
fn coverage_walks_a_block_in_an_argument_on_a_waiting_receiver() {
    let in_argument = waiting_block_viewer("keep(Catalog.new.items.reject { |item| item.empty? })");
    let as_statement = waiting_block_viewer("Catalog.new.items.reject { |item| item.empty? }");
    let (argument, statement) = (
        project_coverage_by_kind(in_argument.path()),
        project_coverage_by_kind(as_statement.path()),
    );
    let total = |report: &serde_json::Value, kind: &str| report[kind]["total"].as_u64().unwrap();
    assert_eq!(
        total(&argument, "method_call"),
        total(&statement, "method_call") + 1,
        "{argument}\n{statement}"
    );
    assert_eq!(
        total(&argument, "value"),
        total(&statement, "value"),
        "{argument}\n{statement}"
    );
}

// A call inside such a block is checked like a call in a statement's block.
#[test]
fn diagnostics_check_a_block_in_an_argument_on_a_waiting_receiver() {
    for body in [
        "Catalog.new.items.reject { |item| 1.nope }",
        "keep(Catalog.new.items.reject { |item| 1.nope })",
        "keep(keep(Catalog.new.items.select { |item| item }.reject { |item| 1.nope }))",
    ] {
        let stdout = diagnostics_for_target(waiting_block_viewer(body).path());
        assert_eq!(
            diagnostic_method_names(&stdout),
            ["nope"],
            "{body}: {stdout}"
        );
    }
}

/// The methods reported missing in `list.<call>`, where `list` is an untyped parameter.
fn unknown_receiver_block_diagnostics(block: &str) -> Vec<String> {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("viewer.rb"),
        format!("class Viewer\n  def show(list) = list.{block}\nend\n"),
    )
    .expect("failed to write source");
    diagnostic_method_names(&diagnostics_for_target(dir.path()))
}

// A parameter of a block on an unknown receiver is `untyped`, not `nil`, whatever its form.
#[test]
fn diagnostics_block_parameters_on_an_unknown_receiver_are_not_nil() {
    for block in [
        "select { _1.name }",
        "select { _2.name }",
        "select { |item,| item.name }",
        "select { |item, *rest| item.name + rest.name }",
        "select { |*rest| rest[1].name }",
        "select { |item, (left, right)| item.name + left.name }",
        "select { |item, count = 1| item.name + count.name }",
        "map { |*rest| rest[1].name }",
        "map { |item, strict: true| item.name + strict.name }",
        "map { |item, **options| options.name }",
        "map { |item, &callback| callback.name }",
        "select do |item|\n    item.name\n  rescue StandardError\n    false\n  end",
    ] {
        let names = unknown_receiver_block_diagnostics(block);
        assert!(names.is_empty(), "{block}: {names:?}");
    }
}

// Known issue: on an unknown receiver, methods named like an iteration (`each`,
// `each_with_index`, ...) are taken to yield one element and no keyword. The receiver is
// unknown, so a second value in `*rest` and a keyword should be `untyped`, as they are for
// `select` and `map`.
#[test]
fn known_issue_each_on_an_unknown_receiver_yields_exactly_one_value() {
    for block in [
        "each { |*rest| rest[1].name }",
        "each { |item, limit: nil| limit.name }",
    ] {
        let names = unknown_receiver_block_diagnostics(block);
        assert_eq!(
            names,
            ["name"],
            "known issue fixed; move `{block}` to the test above"
        );
    }
}

// A block with a keyword or block parameter still binds the values a method of this file
// yields, and so do the numbered parameters of a `super` block. A keyword that is not yielded
// has its default.
#[test]
fn diagnostics_block_parameters_beside_a_keyword_take_the_yielded_values() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("pairs.rb"),
        r#"class Pairs
  def each_pair = yield(1, "a")

  def show
    each_pair { |number, label, strict: nil, &callback| number.first_gap; label.second_gap; strict.third_gap }
    each_pair { |*all, **options| all.first.rest_gap }
  end
end

class Labels < Pairs
  def each_pair
    super { _2.super_gap }
  end
end
"#,
    )
    .expect("failed to write source");
    let stdout = diagnostics_for_target(dir.path());
    let mut reported: Vec<(String, String)> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|d| d["code"] == "missing_method")
        .map(|d| {
            (
                d["method_name"].as_str().unwrap_or_default().to_string(),
                d["message"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    reported.sort();
    let expected = [
        ("first_gap", "Integer"),
        ("rest_gap", "Integer"),
        ("second_gap", "String"),
        ("super_gap", "String"),
        ("third_gap", "NilClass"),
    ];
    assert_eq!(reported.len(), expected.len(), "{stdout}");
    for ((method, message), (expected_method, receiver)) in reported.iter().zip(expected) {
        assert_eq!(method, expected_method, "{stdout}");
        assert!(message.ends_with(&format!("for `{receiver}`")), "{stdout}");
    }
}

// `Stat.new.prefs || {}` reads a column that the model serializes. A self call to that method
// waits for the read to resolve instead of taking `untyped`.
#[test]
fn self_call_on_a_read_of_another_files_serialized_column_waits_for_it() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"stats\" do |t|\n    t.text \"prefs\"\n  end\nend\n",
        ),
        (
            "app/models/stat.rb",
            "class Stat < ApplicationRecord\n  serialize :prefs, type: Hash\nend\n",
        ),
        (
            "app/services/reader.rb",
            "class Reader\n  def with_default = Stat.new.prefs || {}\n  def through_self = with_default\nend\n",
        ),
    ]);
    for line in [
        "  def with_default: -> Hash[untyped, untyped]\n",
        "  def through_self: -> Hash[untyped, untyped]\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

// Known issue: a column named like a method every object has (`Kernel#display`) keeps its
// generated reader in another file, so a read there takes the schema type and misses the
// model's `serialize`. `Reader#display` should return `Hash[untyped, untyped]`, as a read in
// the model's file does.
#[test]
fn known_issue_read_in_another_file_of_a_column_named_like_a_kernel_method_takes_the_schema_type() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"stats\" do |t|\n    t.text \"display\"\n  end\nend\n",
        ),
        (
            "app/models/stat.rb",
            "class Stat < ApplicationRecord\n  serialize :display, type: Hash\n  def own_display = display\nend\n",
        ),
        (
            "app/services/reader.rb",
            "class Reader\n  def display = Stat.new.display\nend\n",
        ),
    ]);
    assert!(
        stdout.contains("  def own_display: -> Hash[untyped, untyped]\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  def display: -> String?\n"),
        "known issue fixed; expect `def display: -> Hash[untyped, untyped]`: {stdout}"
    );
}

// A delegated reader waits for a column the target model replaces, so a self call to it
// takes the merged type.
// A column that a candidate macro names but does not replace, read by a self call in a
// subclass's file, takes the column. The class object's `Module#name` does not answer an
// instance call, even once a call on a class constant loaded `Module`. The `delegate` with
// `prefix:` defines `owner_name` only.
#[test]
fn subclass_read_of_a_column_a_macro_does_not_replace_takes_the_column() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            concat!(
                "ActiveRecord::Schema[7.1].define(version: 1) do\n",
                "  create_table \"namespaces\" do |t|\n",
                "    t.string \"name\", null: false\n",
                "    t.bigint \"owner_id\"\n",
                "  end\n",
                "  create_table \"users\" do |t|\n",
                "    t.string \"name\"\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/user.rb",
            "class User < ApplicationRecord\nend\n",
        ),
        (
            "app/models/namespace.rb",
            concat!(
                "class Namespace < ApplicationRecord\n",
                "  belongs_to :owner, class_name: \"User\"\n",
                "  delegate :name, to: :owner, allow_nil: true, prefix: true\n",
                "  def self.markdown_field(name)\n",
                "    define_method(\"#{name}_html\") { name.to_s }\n",
                "  end\n",
                "  markdown_field :name\n",
                "  def own_name = name\n",
                "end\n",
            ),
        ),
        (
            "app/models/group.rb",
            concat!(
                "class Group < Namespace\n",
                "  def probe = ::Missing::Thing.available\n",
                "  def label = name\n",
                "end\n",
            ),
        ),
    ]);
    for line in [
        "  def owner_name: -> String?\n",
        "  def own_name: -> String\n",
        "  def label: -> String\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

// A `set_*` callback whose return waits on a self call beside a literal arm, and then
// renders `untyped`, is `void` as one whose return is `untyped` at once.
#[test]
fn set_callback_returning_a_waiting_call_beside_a_literal_is_void() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"users\" do |t|\n    t.boolean \"approved\"\n  end\nend\n",
        ),
        (
            "app/models/setting.rb",
            "class Setting\n  def self.mode = store.fetch(:mode)\nend\n",
        ),
        (
            "app/models/user.rb",
            concat!(
                "class User < ApplicationRecord\n",
                "  def set_approved\n",
                "    self.approved = begin\n",
                "      if requires_approval?\n",
                "        false\n",
                "      else\n",
                "        open_registrations? || external?\n",
                "      end\n",
                "    end\n",
                "  end\n",
                "\n",
                "  def requires_approval? = Setting.mode == \"approval\"\n",
                "  def open_registrations? = Setting.mode == \"open\"\n",
                "  def external? = Setting.mode\n",
                "end\n",
            ),
        ),
    ]);
    assert!(stdout.contains("  def set_approved: -> void\n"), "{stdout}");
}

#[test]
fn self_call_to_a_delegated_reader_waits_for_the_target_column() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            concat!(
                "ActiveRecord::Schema[7.1].define(version: 1) do\n",
                "  create_table \"features\" do |t|\n",
                "    t.integer \"level\"\n",
                "    t.bigint \"project_id\"\n",
                "  end\n",
                "  create_table \"projects\" do |t|\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/feature.rb",
            "class Feature < ApplicationRecord\n  attribute :level, default: 10\nend\n",
        ),
        (
            "app/models/project.rb",
            concat!(
                "class Project < ApplicationRecord\n",
                "  has_one :feature\n",
                "  delegate :level, to: :feature, allow_nil: true\n",
                "  def own_level = level\n",
                "end\n",
            ),
        ),
    ]);
    assert!(
        stdout.contains("  def own_level: -> Integer?\n"),
        "{stdout}"
    );
}

// A call on a model class in an argument takes the model's own class for `instance`. A query
// whose return depends on its arguments (`first` or `first(3)`) stays unknown instead of
// taking the base class that defines it.
#[test]
fn model_class_call_in_another_files_argument_binds_the_model() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"orgs\" do |t|\n    t.string \"name\"\n  end\nend\n",
        ),
        (
            "app/models/orgs/org.rb",
            "module Orgs\n  class Org < ApplicationRecord\n  end\nend\n",
        ),
        (
            "app/workers/ping_worker.rb",
            concat!(
                "class PingWorker\n",
                "  def perform\n",
                "    report(Orgs::Org.first)\n",
                "    record(Orgs::Org.create(name: \"x\"))\n",
                "  end\n",
                "\n",
                "  def report(org) = org.name\n",
                "  def record(org) = org.name\n",
                "end\n",
            ),
        ),
    ]);
    for line in [
        "  def report: (untyped org) -> String?\n",
        "  def record: (Orgs::Org org) -> String?\n",
    ] {
        assert!(stdout.contains(line), "missing `{}`: {stdout}", line.trim());
    }
}

// Known issue: a query that a base model defines for every model, read from another file,
// takes the base class. `Reader#latest` should return `Orgs::Org?`.
#[test]
fn known_issue_inherited_query_read_from_another_file_returns_the_base_class() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"orgs\" do |t|\n    t.string \"name\"\n  end\nend\n",
        ),
        (
            "app/models/orgs/org.rb",
            "module Orgs\n  class Org < ApplicationRecord\n  end\nend\n",
        ),
        (
            "app/services/reader.rb",
            "class Reader\n  def latest = Orgs::Org.first\nend\n",
        ),
    ]);
    assert!(
        stdout.contains("  def latest: -> ApplicationRecord?\n"),
        "known issue fixed; expect `def latest: -> Orgs::Org?`: {stdout}"
    );
}

// Known issue: a block call whose receiver waits for another file gets no walk outside the
// receiver chain and arguments of a statement call, so its calls are not reference sites. An
// assignment of the call should count the calls the statement form counts.
#[test]
fn known_issue_coverage_skips_a_block_on_a_waiting_receiver_in_an_assignment() {
    let assigned = waiting_block_viewer("x = Catalog.new.items.reject { |item| item.empty? }");
    let as_statement = waiting_block_viewer("Catalog.new.items.reject { |item| item.empty? }");
    let (assignment, statement) = (
        project_coverage_by_kind(assigned.path()),
        project_coverage_by_kind(as_statement.path()),
    );
    assert!(
        assignment["method_call"]["total"].as_u64().unwrap()
            < statement["method_call"]["total"].as_u64().unwrap(),
        "known issue fixed; expect the statement's count: {assignment}\n{statement}"
    );
}

// A numbered parameter is a local, not a constant: only `Viewer` is a constant reference.
#[test]
fn coverage_counts_a_numbered_parameter_as_a_value() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("viewer.rb"),
        "class Viewer\n  def show(list) = list.select { _1 }\nend\n",
    )
    .expect("failed to write source");
    let report = project_coverage_by_kind(dir.path());
    assert_eq!(
        report["constant_reference"]["total"].as_u64(),
        Some(1),
        "{report}"
    );
    assert_eq!(report["value"]["untyped"].as_u64(), Some(2), "{report}");
}

// Known issue: `extensions` is `untyped`, because one arm of the argument is unknown, and the
// reader of the ivar it is stored in should be `untyped` too (the scenario path gets this
// right). The CLI keeps only the known arm, so the reader is the empty array `[ ]`.
#[test]
fn known_issue_ivar_from_a_partly_unknown_argument_drops_the_unknown_part() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("line.rb"),
        concat!(
            "class Line\n",
            "  attr_reader :extensions\n",
            "  def initialize(extensions)\n",
            "    @extensions = extensions\n",
            "  end\n",
            "end\n",
            "class Spec\n",
            "  def data(file)\n",
            "    extensions = file.ready? ? file.parts : []\n",
            "    Line.new(extensions)\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def initialize: (untyped extensions) -> void\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  def extensions: -> [ ]\n"),
        "known issue fixed; drop this check and assert `def extensions: -> untyped`: {stdout}"
    );
}

// Known issue: a required parameter that also receives an unknown value is `untyped`, but an
// optional one keeps the known part (`?bool flag`). It should be `?untyped flag`.
#[test]
fn known_issue_optional_parameter_drops_an_unknown_argument() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("flags.rb"),
        concat!(
            "class Flags\n",
            "  def required(flag) = nil\n",
            "  def optional(flag = false) = nil\n",
            "  def run(list)\n",
            "    list.each do |item|\n",
            "      required(item.ready?)\n",
            "      optional(item.ready?)\n",
            "    end\n",
            "    required(false)\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def required: (untyped flag) -> nil\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  def optional: (?bool flag) -> nil\n"),
        "known issue fixed; drop this check and assert `?untyped flag`: {stdout}"
    );
}

// The CLI infers each file apart, so a block of a method that another file defines is typed
// from that definition after the files are merged.
#[test]
fn block_of_a_method_from_another_file_takes_its_yields() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("helper.rb"),
        concat!(
            "class Helper\n",
            "  def self.run\n    yield 1.5\n  end\n",
            "  def self.pair\n    yield \"k\", 1\n  end\n",
            "end\n",
            "class Base\n",
            "  def walk\n    yield \"k\", 1\n  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("user.rb"),
        concat!(
            "class User\n",
            "  def use = Helper.run { |value| value.round }\n",
            "  def pass = Helper.run { |value| sink(value) }\n",
            "  def sink(x) = nil\n",
            "  def store = Helper.run { |value| @stored = value }\n",
            "  def stored = @stored\n",
            "  def count = Helper.pair { |key, count| note(key); count }\n",
            "  def note(text) = nil\n",
            "  def unknown = Helper.missing { |value| drop(value) }\n",
            "  def drop(x) = nil\n",
            "  def other = drop(:a)\n",
            "end\n",
            "class Child < Base\n",
            "  def key = walk { |key, _count| label(key) }\n",
            "  def label(text) = text\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in [
        "  def self.run: [R] { (Float) -> R } -> R\n",
        "  def use: -> Integer\n",
        "  def sink: (Float x) -> nil\n",
        "  def store: -> Float\n",
        "  def stored: -> Float\n",
        "  def count: -> 1\n",
        "  def note: (String text) -> nil\n",
        // No definition answers `Helper.missing`, so its block adds no evidence.
        "  def unknown: -> untyped\n",
        "  def drop: (Symbol x) -> nil\n",
        // A call without a receiver reads the definition its class inherits.
        "  def key: -> \"k\"\n",
        "  def label: [T] (T text) -> T\n",
    ] {
        assert!(stdout.contains(line), "missing {line:?} in:\n{stdout}");
    }
}

// Known issue: a block of an inherited method from another file that yields its own argument
// gets an `untyped` parameter, because the reference to the block value keeps no call
// arguments. `Child#given` should return `Integer`, as it does when both classes are in one
// file. A call with a receiver gets its return from the replay of the body.
#[test]
fn known_issue_block_of_a_method_from_another_file_misses_yielded_arguments() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("base.rb"),
        "class Base\n  def with(value)\n    yield value\n  end\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("child.rb"),
        concat!(
            "class Child < Base\n",
            "  def given = with(1) { |value| value + 1 }\n",
            "  def outside = Base.new.with(1) { |value| value + 1 }\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def given: -> untyped\n"),
        "known issue fixed; drop this check and assert `def given: -> Integer`: {stdout}"
    );
    assert!(stdout.contains("  def outside: -> Integer\n"), "{stdout}");
}

// The body is typed again once the other file's yields are known, so what the block gives
// to other methods and to ivars takes the type it has when both classes are in one file.
#[test]
fn block_of_a_method_from_another_file_types_what_it_gives_away() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("helper.rb"),
        "class Helper\n  def self.run\n    yield \"a,b\"\n  end\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("user.rb"),
        concat!(
            "class Line\n",
            "  attr_reader :cells\n",
            "  def initialize(cells)\n",
            "    @cells = cells\n",
            "  end\n",
            "end\n",
            "class User\n",
            "  attr_reader :parts, :line\n",
            "  def use = Helper.run { |line| keep(line.split(\",\")) }\n",
            "  def keep(parts) = nil\n",
            "  def load\n",
            "    Helper.run do |line|\n",
            "      @parts = line.split(\",\")\n",
            "      @line = Line.new(line.split(\",\"))\n",
            "    end\n",
            "    nil\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for expected in [
        "  def keep: (Array[String] parts) -> nil\n",
        "  def parts: -> [\"a\", \"b\"]\n",
        "  def line: -> Line\n",
        "  def cells: -> Array[String]\n",
        "  def initialize: (Array[String] cells) -> void\n",
    ] {
        assert!(stdout.contains(expected), "missing `{expected}`: {stdout}");
    }
}

// A body is read again after `super` types its parameters. A call with a block whose value
// still waits for a definition is the same site then, and keeps its arguments.
#[test]
fn calls_with_a_block_after_super_keep_their_arguments() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("command.rb"),
        concat!(
            "class Command\n",
            "  def initialize(name)\n",
            "    @options = []\n",
            "  end\n",
            "  def add_option(*opts, &handler)\n",
            "    @options << [opts, handler]\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("contents_command.rb"),
        concat!(
            "class ContentsCommand < Command\n",
            "  def initialize\n",
            "    super \"contents\"\n",
            "    add_option(\"--all\", \"All gems\") do |all, options|\n",
            "      options[:all] = all\n",
            "    end\n",
            "    add_option(\"-s\", Array, \"Spec dirs\") do |dirs, options|\n",
            "      options[:dirs] = dirs\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = "  def add_option: (*(String | singleton(Array)) opts) ?{ (?) -> untyped } -> ";
    assert!(stdout.contains(expected), "missing `{expected}`: {stdout}");
}

// A coverage site in such a body counts the type the replay gives it, as it does when both
// classes are in one file.
#[test]
fn coverage_grades_block_value_sites_from_the_replay() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("helper.rb"),
        "class Helper\n  def self.run\n    yield \"a,b\"\n    nil\n  end\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("user.rb"),
        concat!(
            "class User\n",
            "  attr_reader :parts\n",
            "  def load\n",
            "    Helper.run do |line|\n",
            "      line.chomp!\n",
            "      @parts = line.split(\",\")\n",
            "    end\n",
            "  end\n",
            "end\n",
        ),
    )
    .expect("failed to write source");
    let report = project_coverage_by_kind(dir.path());
    for kind in ["value", "method_call"] {
        assert_eq!(report[kind]["untyped"].as_u64(), Some(0), "{report}");
        assert_eq!(report[kind]["unknown"].as_u64(), Some(0), "{report}");
    }
}

// Known issue: a call with a block on a class whose method another file defines returns the
// receiver when the method has the name of an `Enumerable` method. `Reader#run` should
// return `Integer`, as it does when both classes are in one file.
#[test]
fn known_issue_block_call_named_like_enumerable_returns_the_receiver() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("source.rb"),
        "class Source\n  def each_entry\n    yield 1\n  end\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("reader.rb"),
        "class Reader\n  def run = Source.new.each_entry { |value| value + 1 }\nend\n",
    )
    .expect("failed to write source");
    let output = tyda_bin()
        .arg(dir.path().to_str().unwrap())
        .output()
        .expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def run: -> Source\n"),
        "known issue fixed; drop this check and assert `def run: -> Integer`: {stdout}"
    );
}

// Known issue: in the model's own file, a read of a column whose reader the model replaces with
// a typed def keeps the schema type. `User#own_nickname` should return `String`, the return of
// `User#nickname`, as a read from another file does.
#[test]
fn known_issue_own_file_read_ignores_typed_reader_override() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            concat!(
                "ActiveRecord::Schema[7.1].define(version: 1) do\n",
                "  create_table \"users\" do |t|\n",
                "    t.string \"name\"\n",
                "    t.string \"nickname\"\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/user.rb",
            concat!(
                "class User < ApplicationRecord\n",
                "  def nickname = name.to_s\n",
                "  def own_nickname = nickname\n",
                "end\n",
            ),
        ),
    ]);
    assert!(stdout.contains("  def nickname: -> String\n"), "{stdout}");
    assert!(
        stdout.contains("  def own_nickname: -> String?\n"),
        "{stdout}"
    );
}

// Known issue: a reader that a concern defines over a column is only known in the model's own
// file, which includes the concern. A read from another file keeps the schema type.
// `Profile#nickname` should return `Integer`, the return of `Nicknamed#nickname`.
#[test]
fn known_issue_read_in_another_file_ignores_reader_override_from_concern() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"users\" do |t|\n    t.string \"nickname\"\n  end\nend\n",
        ),
        (
            "app/models/concerns/nicknamed.rb",
            "module Nicknamed\n  extend ActiveSupport::Concern\n  def nickname = 1\nend\n",
        ),
        (
            "app/models/user.rb",
            "class User < ApplicationRecord\n  include Nicknamed\nend\n",
        ),
        (
            "app/services/profile.rb",
            "class Profile\n  def nickname = User.new.nickname\nend\n",
        ),
    ]);
    assert!(
        stdout.contains("  def nickname: -> String?\n"),
        "known issue fixed; drop this check and expect `def nickname: -> Integer`: {stdout}"
    );
}

// Known issue: a class method's self call to a method defined in another file resolves at the
// end without knowing it ran on the class object, so an instance method of the same name wins.
// `Child.baz` should return `"s"`, the return of `Base.foo`.
#[test]
fn known_issue_class_method_self_call_into_another_file_reaches_the_instance_method() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    fs::write(
        dir.path().join("a_base.rb"),
        "class Base\n  def foo = 1\n  def self.foo = \"s\"\nend\n",
    )
    .expect("failed to write source");
    fs::write(
        dir.path().join("b_child.rb"),
        "class Child < Base\n  def self.baz = foo\nend\n",
    )
    .expect("failed to write source");
    let output = tyda_bin().arg(dir.path()).output().expect("failed to run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("  def self.baz: -> 1\n"),
        "known issue fixed; drop this check and expect `def self.baz: -> \"s\"`: {stdout}"
    );
}

// Known issue: `Issue.open` is deferred in a file without the model body, but resolving the
// local that holds it for the next call reaches the private `Kernel#open`, so `where` runs on
// `IO?`. `Reminder.split` should return `ActiveRecord::Relation[Issue]`.
#[test]
fn known_issue_deferred_scope_named_like_kernel_open_resolves_to_io_for_the_next_call() {
    let stdout = render_rails_project(&[
        (
            "db/schema.rb",
            "ActiveRecord::Schema[7.1].define(version: 1) do\n  create_table \"issues\" do |t|\n    t.boolean \"is_closed\"\n  end\nend\n",
        ),
        (
            "app/models/issue.rb",
            "class Issue < ApplicationRecord\n  scope :open, -> { where(is_closed: false) }\nend\n",
        ),
        (
            "app/models/reminder.rb",
            concat!(
                "class Reminder\n",
                "  def self.split\n",
                "    opened = Issue.open\n",
                "    opened.where(is_closed: true)\n",
                "  end\n",
                "end\n",
            ),
        ),
    ]);
    assert!(
        stdout.contains("  def self.split: -> untyped\n"),
        "known issue fixed; drop this check and expect ActiveRecord::Relation[Issue]: {stdout}"
    );
}
