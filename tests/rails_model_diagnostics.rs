#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "integration test assertions"
)]

//! Missing-method diagnostics on schema-backed Active Record models. A model's class
//! surface and gem-generated methods are only partly modeled, so those calls stay silent
//! while a missing instance method on a known schema is still reported.

use std::collections::BTreeSet;
use std::process::Command;

use tempfile::tempdir;

const SCHEMA: &str = r#"
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "reports", force: :cascade do |t|
    t.string "title"
    t.string "file"
    t.string "encrypted_token"
  end
  create_table "billing_invoices", force: :cascade do |t|
    t.string "number"
  end
  create_table "licenses", force: :cascade do |t|
    t.string "plan"
  end
  create_table "notes", force: :cascade do |t|
    t.string "noteable_type"
    t.integer "noteable_id"
  end
  create_table "tasks", force: :cascade do |t|
    t.date "start_date"
    t.date "due_date"
    t.integer "lft"
    t.integer "rgt"
    t.string "account"
    t.integer "done_ratio", default: 0, null: false
  end
end
"#;

const APPLICATION_RECORD: &str =
    "class ApplicationRecord < ActiveRecord::Base\n  self.abstract_class = true\nend\n";

/// Runs `tyda --diagnostics` on a Rails project and returns the unresolved `Owner#method` set.
fn missing_methods(files: &[(&str, &str)]) -> BTreeSet<String> {
    missing_method_lines(files)
        .into_iter()
        .map(|(_, method)| method)
        .collect()
}

/// Runs `tyda --diagnostics` on a Rails project and returns `(line, Owner#method)` pairs.
fn missing_method_lines(files: &[(&str, &str)]) -> Vec<(u64, String)> {
    let project = tempdir().expect("temporary project");
    let root = project.path();
    let mut all_files = vec![
        (
            "Gemfile",
            "source \"https://rubygems.org\"\ngem \"rails\"\ngem \"devise\"\n",
        ),
        ("db/schema.rb", SCHEMA),
        ("app/models/application_record.rb", APPLICATION_RECORD),
    ];
    all_files.extend_from_slice(files);
    for (path, content) in all_files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("parent directory"))
            .expect("create directory");
        std::fs::write(path, content).expect("write project file");
    }

    let output = Command::new(env!("CARGO_BIN_EXE_tyda"))
        .args(["--diagnostics", "app"])
        .current_dir(root)
        .output()
        .expect("run Tyda diagnostics");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8 diagnostics")
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|diagnostic| diagnostic["code"] == "missing_method")
        .filter_map(|diagnostic| {
            Some((
                diagnostic["line"].as_u64()?,
                diagnostic["unresolved_method"].as_str()?.to_string(),
            ))
        })
        .collect()
}

#[test]
fn model_class_methods_from_rails_and_gems_are_not_reported() {
    let missing = missing_methods(&[
        (
            "app/models/billing.rb",
            "module Billing\n  def self.table_name_prefix = \"billing_\"\nend\n",
        ),
        (
            "app/models/billing/invoice.rb",
            concat!(
                "class Billing::Invoice < ApplicationRecord\n",
                "  scope :numbered, -> { where(\"#{table_name}.number IS NOT NULL\") }\n",
                "  state_machine :status do\n",
                "    state :open\n",
                "  end\n",
                "  def self.record(number)\n",
                "    upsert({ number: number }, unique_by: :number)\n",
                "  end\n",
                "  def label = Billing::Invoice.human_attribute_name(:number)\n",
                "  def broken = numbr\n",
                "end\n",
            ),
        ),
    ]);
    assert_eq!(
        missing,
        BTreeSet::from(["Billing::Invoice#numbr".to_string()]),
        "{missing:?}"
    );
}

#[test]
fn a_module_prepended_to_relation_follows_the_relation_surface() {
    // `annotated` returns `self`, which is typed as the module; the relation it is mixed
    // into forwards unknown methods to the model, so the chained calls stay silent.
    let missing = missing_methods(&[
        (
            "app/models/annotated_relation.rb",
            concat!(
                "module AnnotatedRelation\n",
                "  def annotated(note:)\n",
                "    self\n",
                "  end\n",
                "end\n",
                "\n",
                "class ActiveRecord::Relation\n",
                "  def loaded_ids = ids\n",
                "end\n",
                "\n",
                "ActiveRecord::Relation.prepend(AnnotatedRelation)\n",
            ),
        ),
        (
            "app/models/report.rb",
            concat!(
                "class Report < ApplicationRecord\n",
                "  scope :titled, -> { where.not(title: nil) }\n",
                "  def self.recent = all.annotated(note: \"x\").where(title: \"a\").titled\n",
                "  def broken = titel\n",
                "end\n",
            ),
        ),
    ]);
    assert_eq!(
        missing,
        BTreeSet::from(["Report#titel".to_string()]),
        "{missing:?}"
    );
}

#[test]
fn class_methods_of_a_concern_follow_the_model_class_surface() {
    let missing = missing_methods(&[
        (
            "app/models/concerns/quoted_columns.rb",
            concat!(
                "module QuotedColumns\n",
                "  extend ActiveSupport::Concern\n",
                "  class_methods do\n",
                "    def quoted_title = adapter_class.quote_column_name(:title)\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/report.rb",
            "class Report < ApplicationRecord\n  include QuotedColumns\nend\n",
        ),
    ]);
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn names_given_to_unknown_macros_are_not_reported() {
    let missing = missing_methods(&[(
        "app/models/report.rb",
        concat!(
            "class Report < ApplicationRecord\n",
            "  attr_encrypted :token, key: \"secret\"\n",
            "  mount_uploader :file, ReportUploader\n",
            "  def rotate?\n",
            "    token.present? && token_changed?\n",
            "  end\n",
            "  def content = file.read\n",
            "  def drop = remove_file!\n",
            "  def cell(name) = self[\"cell_#{name}\"]\n",
            "  def summary = slice(:title)\n",
            "  def broken = secret_value\n",
            "end\n",
        ),
    )]);
    assert_eq!(
        missing,
        BTreeSet::from(["Report#secret_value".to_string()]),
        "{missing:?}"
    );
}

#[test]
fn modules_included_at_runtime_open_the_model_surface() {
    let missing = missing_methods(&[
        (
            "app/models/concerns/routing.rb",
            concat!(
                "module Routing\n",
                "  extend ActiveSupport::Concern\n",
                "  included do\n",
                "    include Routing.url_helpers\n",
                "  end\n",
                "  def self.url_helpers = Rails.application.routes.url_helpers\n",
                "end\n",
            ),
        ),
        (
            "app/models/report.rb",
            concat!(
                "class Report < ApplicationRecord\n",
                "  include Routing\n",
                "  def url = report_download_url(self)\n",
                "end\n",
            ),
        ),
        (
            "app/models/user.rb",
            concat!(
                "class User < ApplicationRecord\n",
                "  devise :database_authenticatable, :recoverable\n",
                "  def expired? = !reset_password_period_valid?\n",
                "end\n",
            ),
        ),
    ]);
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn a_table_without_a_model_class_does_not_prove_its_surface() {
    let missing = missing_methods(&[(
        "app/models/report.rb",
        concat!(
            "class Report < ApplicationRecord\n",
            "  def licensed? = License.feature_available?(:reports)\n",
            "end\n",
        ),
    )]);
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn readers_generated_from_macro_names_and_select_aliases_are_not_reported() {
    let missing = missing_methods(&[
        (
            "app/models/concerns/file_mounter.rb",
            concat!(
                "module FileMounter\n",
                "  extend ActiveSupport::Concern\n",
                "  class_methods do\n",
                "    def mount_file(uploader, field: :file)\n",
                "      mount_uploader(field, uploader)\n",
                "    end\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/report.rb",
            concat!(
                "class Report < ApplicationRecord\n",
                "  include FileMounter\n",
                "  mount_file ReportUploader\n",
                "  attribute :draft_path, default: nil\n",
                "  jsonb_accessor :settings, level: :integer\n",
                "  def readable? = file.exists? && draft_path?\n",
                "  def level_changed_recently? = level_changed?\n",
                "  def summary = self.class.where(title: \"x\").select(\"count(*) AS total\").first!.total\n",
                "  def broken = summary_text\n",
                "end\n",
            ),
        ),
        (
            "app/workers/report_worker.rb",
            "class ReportWorker\n  def perform(id) = Report.find(id).file.open_stream\nend\n",
        ),
    ]);
    assert_eq!(
        missing,
        BTreeSet::from(["Report#summary_text".to_string()]),
        "{missing:?}"
    );
}

#[test]
fn attribute_methods_and_class_attribute_readers_are_known_on_the_instance() {
    let missing = missing_methods(&[(
        "app/models/report.rb",
        concat!(
            "class Report < ApplicationRecord\n",
            "  def a(name) = has_attribute?(name) && attribute_present?(name)\n",
            "  def b = attribute_names + [read_attribute(:title), self[:file]]\n",
            "  def c = \"#{table_name_prefix}reports#{table_name_suffix}\"\n",
            "  def d = [pluralize_table_names, record_timestamps, store_full_sti_class]\n",
            "  def broken = has_attribut?(:title)\n",
            "end\n",
        ),
    )]);
    assert_eq!(
        missing,
        BTreeSet::from(["Report#has_attribut?".to_string()]),
        "{missing:?}"
    );
}

#[test]
fn a_presence_validated_polymorphic_type_stays_non_nil_after_a_second_pass() {
    // `extend` runs the class body again; the polymorphic reader must keep `String`.
    let missing = missing_methods(&[(
        "app/models/note.rb",
        concat!(
            "class Note < ApplicationRecord\n",
            "  extend ActiveModel::Naming\n",
            "  belongs_to :noteable, polymorphic: true\n",
            "  validates :noteable_type, presence: true\n",
            "  def ability_name = noteable_type.demodulize\n",
            "end\n",
        ),
    )]);
    assert!(
        !missing.contains("NilClass#demodulize"),
        "unexpected reports: {missing:?}"
    );
}

#[test]
fn nil_guarded_self_readers_are_not_reported() {
    let missing = missing_method_lines(&[(
        "app/models/task.rb",
        concat!(
            "class Task < ApplicationRecord\n",
            "  attr_reader :note\n",
            "  def assign_note(flag)\n",
            "    @note = flag ? \"a\" : nil\n",
            "  end\n",
            "  def plain_value = rand > 0.5 ? 1 : nil\n",
            "  def nested_operand\n",
            "    return false if start_date.nil? || due_date.nil?\n",
            "    x = start_date + ((due_date - start_date + 1) * done_ratio / 100).floor\n",
            "    x\n",
            "  end\n",
            "  def nested_operand_after_attr_reader_guard\n",
            "    return false if note.nil?\n",
            "    x = note + (done_ratio * 1).to_s\n",
            "    x\n",
            "  end\n",
            "  def nested_operand_after_plain_method_guard\n",
            "    return false if plain_value.nil?\n",
            "    x = plain_value + (done_ratio * 1)\n",
            "    x\n",
            "  end\n",
            "  def parenthesized_conjunction\n",
            "    (start_date && due_date) ? due_date - start_date : 0\n",
            "  end\n",
            "  def parenthesized_conjunction_in_if\n",
            "    if (note && plain_value)\n",
            "      note + plain_value.to_s\n",
            "    end\n",
            "  end\n",
            "  def explicit_self_reader\n",
            "    if self.account && self.account.include?(\"$login\")\n",
            "      self.account.sub(\"$login\", \"x\")\n",
            "    end\n",
            "  end\n",
            "  def explicit_self_guard_bare_use\n",
            "    return 0 if self.lft.nil?\n",
            "    lft + 1\n",
            "  end\n",
            "  def bare_guard_explicit_self_use\n",
            "    return 0 if lft.nil?\n",
            "    self.lft + 1\n",
            "  end\n",
            "  def other_guard_forms\n",
            "    a = start_date && start_date + 1\n",
            "    b = start_date ? start_date + 1 : nil\n",
            "    c = (start_date + 1 if start_date)\n",
            "    [a, b, c]\n",
            "  end\n",
            "  def unguarded\n",
            "    rgt - lft\n",
            "  end\n",
            "  def written_after_guard\n",
            "    return 0 if lft.nil?\n",
            "    self.lft = nil\n",
            "    lft + 1\n",
            "  end\n",
            "  def explicit_self_written_after_guard\n",
            "    return 0 if self.lft.nil?\n",
            "    self.lft = nil\n",
            "    self.lft + 1\n",
            "  end\n",
            "  def unknown_call_after_guard\n",
            "    return 0 if lft.nil?\n",
            "    reload\n",
            "    lft + 1\n",
            "  end\n",
            "end\n",
        ),
    )]);
    assert_eq!(
        missing,
        [
            (50, "NilClass#-".to_string()),
            (55, "NilClass#+".to_string()),
            (60, "NilClass#+".to_string()),
            (65, "NilClass#+".to_string()),
        ],
        "only unguarded reads and reads after a write stay reported"
    );
}

#[test]
fn reader_after_a_column_write_reads_the_written_value() {
    let missing = missing_method_lines(&[(
        "app/models/task.rb",
        concat!(
            "class Task < ApplicationRecord\n",
            "  attr_accessor :note\n",
            "  def target_lft = rand(10)\n",
            "  def untyped_lft = Object.const_get(:Lft).call\n",
            "  def maybe_lft = rand > 0.5 ? 1 : nil\n",
            "  def clear_note\n",
            "    self.note = nil\n",
            "  end\n",
            "  def move\n",
            "    self.lft = target_lft\n",
            "    self.rgt = lft + 1\n",
            "  end\n",
            "  def move_explicit_self\n",
            "    self.lft = target_lft\n",
            "    self.rgt = self.lft + 1\n",
            "  end\n",
            "  def move_untyped\n",
            "    self.lft = untyped_lft\n",
            "    self.rgt = lft + 1\n",
            "  end\n",
            "  def cast_to_column\n",
            "    self.lft = \"3\"\n",
            "    lft + 1\n",
            "  end\n",
            "  def attr_writer_pair\n",
            "    self.note = \"text\"\n",
            "    note.upcase\n",
            "  end\n",
            "  def maybe_nil\n",
            "    self.lft = maybe_lft\n",
            "    lft + 1\n",
            "  end\n",
            "  def after_reload\n",
            "    self.lft = target_lft\n",
            "    reload\n",
            "    lft + 1\n",
            "  end\n",
            "  def after_another_write\n",
            "    self.lft = target_lft\n",
            "    self.rgt = 1\n",
            "    lft + 1\n",
            "  end\n",
            "  def account=(value)\n",
            "    super(value.presence)\n",
            "  end\n",
            "  def source_writer\n",
            "    self.account = \"x\"\n",
            "    account.upcase\n",
            "  end\n",
            "end\n",
        ),
    )]);
    assert_eq!(
        missing,
        [
            (31, "NilClass#+".to_string()),
            (36, "NilClass#+".to_string()),
            (41, "NilClass#+".to_string()),
            (48, "NilClass#upcase".to_string()),
        ],
        "a read after a generated writer has the written value; other reads keep the reader type"
    );
}

#[test]
fn reader_after_a_column_write_in_an_included_module() {
    let missing = missing_method_lines(&[
        (
            "app/models/concerns/nested_set.rb",
            concat!(
                "module NestedSet\n",
                "  def target_lft = rand(10)\n",
                "  def move\n",
                "    self.lft = target_lft\n",
                "    self.rgt = lft + 1\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/concerns/rgt_override.rb",
            concat!(
                "module RgtOverride\n",
                "  def rgt=(value)\n",
                "    super(value.presence)\n",
                "  end\n",
                "end\n",
            ),
        ),
        (
            "app/models/task.rb",
            concat!(
                "class Task < ApplicationRecord\n",
                "  include NestedSet\n",
                "  include RgtOverride\n",
                "  def widen\n",
                "    self.rgt = 2\n",
                "    rgt + 1\n",
                "  end\n",
                "end\n",
            ),
        ),
    ]);
    assert_eq!(
        missing,
        [(6, "NilClass#+".to_string())],
        "a module writes the includer's column; a mixin writer may do anything"
    );
}

#[test]
fn validator_subclasses_know_the_validator_api() {
    let missing = missing_methods(&[
        (
            "app/validators/dup_validator.rb",
            concat!(
                "class DupValidator < ActiveModel::EachValidator\n",
                "  def validate_each(record, attribute, value)\n",
                "    record.errors.add(attribute, \"x\") if options[:scope] && attributes\n",
                "  end\n",
                "  def check_validity! = kind\n",
                "  def broken = optionz\n",
                "end\n",
            ),
        ),
        (
            "app/validators/any_validator.rb",
            concat!(
                "class AnyValidator < ActiveModel::Validator\n",
                "  def validate(record) = options[:fields] && kind\n",
                "end\n",
            ),
        ),
        (
            "app/validators/child_validator.rb",
            concat!(
                "class ChildValidator < DupValidator\n",
                "  def validate_each(record, attribute, value) = options\n",
                "end\n",
            ),
        ),
    ]);
    assert_eq!(
        missing,
        BTreeSet::from(["DupValidator#optionz".to_string()]),
        "{missing:?}"
    );
}
