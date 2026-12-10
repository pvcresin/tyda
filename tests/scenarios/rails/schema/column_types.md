# Rails / Schema / Column Types

## Map schema.rb column types to accessor types

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "posts", force: :cascade do |t|
    t.jsonb "meta"
    t.jsonb "config", null: false
    t.json "payload"
    t.hstore "props"
    t.decimal "amount", precision: 10, scale: 2
    t.date "due_on"
    t.string "tags", array: true
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = meta
  def b = config
  def c = payload
  def d = props
  def e = amount
  def f = due_on
  def h = tags
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> untyped
  def b: -> untyped
  def c: -> untyped
  def d: -> untyped
  def e: -> BigDecimal?
  def f: -> Date?
  def h: -> Array[String]?
end
```

## Map datetime from schema.rb to TimeWithZone

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "posts", force: :cascade do |t|
    t.jsonb "meta"
    t.jsonb "config", null: false
    t.json "payload"
    t.hstore "props"
    t.decimal "amount", precision: 10, scale: 2
    t.date "due_on"
    t.datetime "published_at"
    t.string "tags", array: true
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def g = published_at
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def g: -> ActiveSupport::TimeWithZone?
end
```

## Map explicit types in `t.column`

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "events", force: :cascade do |t|
    t.column "occurred_at", :timestamp, null: false
    t.column "due_on", :date
  end
end
```

```ruby
class ApplicationRecord; end

class Event < ApplicationRecord
  def happened_at = occurred_at
  def due_date = due_on
end
```

### result

```rbs
class ApplicationRecord
end

class Event < ApplicationRecord
  def happened_at: -> ActiveSupport::TimeWithZone
  def due_date: -> Date?
end
```

## Map structure.sql column types to accessor types

### update

`db/structure.sql`

```sql
CREATE TABLE public.posts (
    id bigint NOT NULL,
    meta jsonb,
    config jsonb NOT NULL,
    payload json,
    props hstore,
    amount numeric(10,2),
    due_on date,
    tags character varying[]
);
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = meta
  def b = config
  def c = payload
  def d = props
  def e = amount
  def f = due_on
  def h = tags
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> untyped
  def b: -> untyped
  def c: -> untyped
  def d: -> untyped
  def e: -> BigDecimal?
  def f: -> Date?
  def h: -> Array[String]?
end
```

## Map datetime from structure.sql to TimeWithZone

### update

`db/structure.sql`

```sql
CREATE TABLE public.posts (
    id bigint NOT NULL,
    meta jsonb,
    config jsonb NOT NULL,
    payload json,
    props hstore,
    amount numeric(10,2),
    due_on date,
    published_at timestamp(6) without time zone,
    tags character varying[]
);
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def g = published_at
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def g: -> ActiveSupport::TimeWithZone?
end
```

## Keep not-null decimal and date non-nilable

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "posts", force: :cascade do |t|
    t.decimal "amount", null: false
    t.date "due_on", null: false
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = amount
  def b = due_on
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> BigDecimal
  def b: -> Date
end
```

## Resolve dirty-tracking methods from schema columns

```yaml
known_issue: true
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "posts", force: :cascade do |t|
    t.string "title"
    t.integer "views", null: false
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title_changed?
  def b = title_was
  def c = title_change
  def d = saved_change_to_title
  def e = views_in_database
  def f = title_will_change!
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> bool
  def b: -> String?
  def c: -> [String?, String?]?
  def d: -> Array[String?]?
  def e: -> Integer?
  def f: -> void
end
```

## Timestamps columns use the datetime column type

```yaml
rails_version: 7.1.0
```

### update

### file: db/schema.rb

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "posts", force: :cascade do |t|
    t.timestamps
  end
end
```

### file: app/models/post.rb

```ruby
class Post < ApplicationRecord
end
```

```ruby
class PostTimes
  def created = Post.new.created_at
  def updated = Post.new.updated_at
end
```

### result

```rbs
class PostTimes
  def created: -> ActiveSupport::TimeWithZone
  def updated: -> ActiveSupport::TimeWithZone
end
```

## A uuid primary key types id as String

```yaml
rails_version: 7.1.0
```

### update

### file: db/schema.rb

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "jobs", id: :uuid, force: :cascade do |t|
    t.string "name"
  end
end
```

### file: app/models/job.rb

```ruby
class Job < ApplicationRecord
end
```

```ruby
class JobIds
  def job_id = Job.new.id
  def job_ids = Job.ids
end
```

### result

```rbs
class JobIds
  def job_id: -> String
  def job_ids: -> Array[String]
end
```

## TimeWithZone columns answer Time methods through the zone

```yaml
rails_version: 7.1.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "users", id: :serial, force: :cascade do |t|
    t.datetime "updated_at", null: false
  end
end
```

```ruby
class ApplicationRecord; end

class User < ApplicationRecord
  def key = id
  def elapsed = updated_at - Time.now
  def shifted = updated_at + 1.day
  def earlier = updated_at - 60
  def before = updated_at - 1.day
  def rounded = updated_at.round
  def sunday = updated_at.sunday?
  def day = updated_at.to_date
end
```

### result

```rbs
class ApplicationRecord
end

class User < ApplicationRecord
  def key: -> Integer
  def elapsed: -> Float
  def shifted: -> ActiveSupport::TimeWithZone
  def earlier: -> ActiveSupport::TimeWithZone
  def before: -> ActiveSupport::TimeWithZone
  def rounded: -> ActiveSupport::TimeWithZone
  def sunday: -> bool
  def day: -> Date
end
```

## Map PostgreSQL native column types

```yaml
rails_version: 7.1.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "hosts", id: :bigserial, force: :cascade do |t|
    t.inet "address", null: false
    t.interval "ttl", null: false
    t.money "price", null: false
    t.daterange "window", null: false
    t.timestamptz "seen_at", null: false
  end
end
```

```ruby
class ApplicationRecord; end

class Host < ApplicationRecord
  def key = id
  def ip = address
  def lifetime = ttl
  def cost = price
  def span = window
  def seen = seen_at
end
```

### result

```rbs
class ApplicationRecord
end

class Host < ApplicationRecord
  def key: -> Integer
  def ip: -> IPAddr
  def lifetime: -> ActiveSupport::Duration
  def cost: -> BigDecimal
  def span: -> Range[Date]
  def seen: -> ActiveSupport::TimeWithZone
end
```

## Attribute decorators keep the column reader and literal attribute reads use it

```yaml
rails_version: 7.1.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "account_stats", force: :cascade do |t|
    t.string "acct", default: "", null: false
    t.bigint "statuses_count", default: 0, null: false
  end
end
```

```ruby
class ApplicationRecord; end

class AccountStat < ApplicationRecord
  normalizes :acct, with: ->(acct) { acct.strip }
  encrypts :acct

  def shout = acct.upcase
  def statuses_count = [attributes["statuses_count"], 0].max
  def by_index = self[:acct]
end
```

### result

```rbs
class AccountStat < ApplicationRecord
  def self.normalize_value_for: (Symbol name, untyped value) -> untyped
  def shout: -> String
  def statuses_count: -> Integer
  def by_index: -> String
end

class ApplicationRecord
end
```

## super in an attribute override reaches the generated column method

```yaml
rails_version: 7.1.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "commit_statuses", force: :cascade do |t|
    t.string "before_sha"
    t.boolean "emails_enabled", null: false
  end
end
```

```ruby
class ApplicationRecord; end

class CommitStatus < ApplicationRecord
  def before_sha
    super || "0000"
  end

  def emails_enabled?
    !!super
  end
end
```

### result

```rbs
class ApplicationRecord
end

class CommitStatus < ApplicationRecord
  def before_sha: -> String
  def emails_enabled?: -> bool
end
```

## Keep column nullability for super in an accessor override

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "logs", force: :cascade do |t|
    t.string "action", default: "", null: false
    t.string "kind"
  end
end
```

```ruby
class ApplicationRecord; end

class Log < ApplicationRecord
  def action = super

  def kind = super
end
```

### result

```rbs
class ApplicationRecord
end

class Log < ApplicationRecord
  def action: -> String
  def kind: -> String?
end
```

## A def that overrides a column writer keeps its own parameter

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "time_entries", force: :cascade do |t|
    t.float "hours"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class TimeEntry < ApplicationRecord
  def hours=(h)
    @text = h.is_a?(String) ? h : nil
  end

  def text = @text
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class TimeEntry < ApplicationRecord
  def hours=: (untyped h) -> String?
  def text: -> String?
end
```

## A reader override does not change what `self[:col]` reads

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "custom_fields", force: :cascade do |t|
    t.text "default_value"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class CustomField < ApplicationRecord
  def default_value
    self[:default_value] || 1
  end

  def raw = self[:default_value]
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class CustomField < ApplicationRecord
  def default_value: -> (String | 1)
  def raw: -> String?
end
```

## Column accessor overrides keep their own parameters and reach the column with super

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "time_entries", force: :cascade do |t|
    t.float "hours"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class TimeEntry < ApplicationRecord
  def hours=(h)
    super(h.is_a?(String) ? h.to_f : h)
  end

  def hours(unit = 1)
    super()
  end

  def hours?(min)
    min.is_a?(Integer) ? min : nil
  end
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class TimeEntry < ApplicationRecord
  def hours=: (untyped h) -> Float?
  def hours: (?Integer unit) -> Float?
  def hours?: (untyped min) -> Integer?
end
```

## An alias of a predicate override reads the instance accessor, not a class method

```yaml
known_issue: true
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "versions", force: :cascade do |t|
    t.boolean "prerelease"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Version < ApplicationRecord
  def self.prerelease
    where(prerelease: true)
  end

  def prerelease?
    !!to_gem_version.prerelease?
  end
  alias prerelease prerelease?

  def update_prerelease
    self[:prerelease] = prerelease
  end
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Version < ApplicationRecord
  def self.prerelease: -> ActiveRecord::Relation[Version]
  def prerelease?: -> untyped
  def update_prerelease: -> untyped
  alias prerelease prerelease?
end
```

## An untyped reader override reads the column type in the same file

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "settings", force: :cascade do |t|
    t.text "value"
  end
end
```

```ruby
class Setting < ApplicationRecord
  def value
    v = read_attribute(:value)
    v = YAML.safe_load(v) if v.is_a?(String)
    v
  end

  def same_file = value
end
```

### result

```rbs
class Setting < ApplicationRecord
  def value: -> untyped
  def same_file: -> String?
end
```

## Treat a column named by an unknown macro as replaced

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "documents", force: :cascade do |t|
    t.string "file"
    t.string "title"
  end
end
```

```ruby
class ApplicationRecord; end

class Document < ApplicationRecord
  mount_uploader :file, DocumentUploader

  def attachment = file

  def heading = title
end
```

### result

```rbs
class ApplicationRecord
end

class Document < ApplicationRecord
  def attachment: -> untyped
  def heading: -> String?
end
```

## Keep a column named by an unknown validation macro

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "hooks", force: :cascade do |t|
    t.string "url"
  end
end
```

```ruby
class ApplicationRecord; end

class Hook < ApplicationRecord
  validates_formatting_of :url, using: :url

  def payload = { "url" => url }
end
```

### result

```rbs
class ApplicationRecord
end

class Hook < ApplicationRecord
  def payload: -> { "url" => String? }
end
```

## Treat a column named by a macro from a concern as replaced

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "documents", force: :cascade do |t|
    t.string "file"
    t.string "title"
  end
end
```

`app/models/concerns/file_mounter.rb`

```ruby
module FileMounter
  extend ActiveSupport::Concern

  class_methods do
    def mount_file(uploader, field: :file)
      mount_uploader(field, uploader)
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Document < ApplicationRecord
  include FileMounter
  mount_file DocumentUploader

  def attachment = file

  def heading = title
end
```

### result

```rbs
class ApplicationRecord
end

class Document < ApplicationRecord
  include FileMounter

  def attachment: -> untyped
  def heading: -> String?
end
```

## Keep a column named by a concern macro that only stores the name

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "clusters", force: :cascade do |t|
    t.string "namespace"
  end
end
```

`app/models/concerns/nullify_if_blank.rb`

```ruby
module NullifyIfBlank
  extend ActiveSupport::Concern

  class_methods do
    def nullify_if_blank(*attributes)
      self.attributes_to_nullify += attributes
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Cluster < ApplicationRecord
  include NullifyIfBlank
  nullify_if_blank :namespace

  def lower_namespace = namespace&.downcase
end
```

### result

```rbs
class ApplicationRecord
end

class Cluster < ApplicationRecord
  include NullifyIfBlank

  def lower_namespace: -> String?
end
```

## Keep a column a concern macro only passes to a validation

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "profiles", force: :cascade do |t|
    t.string "bio"
  end
end
```

`app/models/concerns/sanitizable.rb`

```ruby
module Sanitizable
  extend ActiveSupport::Concern

  class_methods do
    def sanitizes(*attrs, **options)
      before_validation(**options) do
        attrs.each { |attr| public_send("#{attr}=", public_send(attr)&.strip) }
      end

      validates_each(*attrs, **options) { |record, attr, value| }
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Profile < ApplicationRecord
  include Sanitizable
  sanitizes :bio

  def summary = bio
end
```

### result

```rbs
class ApplicationRecord
end

class Profile < ApplicationRecord
  include Sanitizable

  def summary: -> String?
end
```

## Treat a column a concern macro passes to a method-defining call as replaced

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "documents", force: :cascade do |t|
    t.string "file"
    t.string "body"
    t.string "title"
  end
end
```

`app/models/concerns/file_mounter.rb`

```ruby
module FileMounter
  extend ActiveSupport::Concern

  class_methods do
    def mounts(*names) = mount_each(*names)

    def mount_each(*names) = mount_uploader(*names)

    def wraps(name) = define_method(name) { super() }
  end
end
```

```ruby
class ApplicationRecord; end

class Document < ApplicationRecord
  include FileMounter
  mounts :file
  wraps :body

  def attachment = file

  def text = body

  def heading = title
end
```

### result

```rbs
class ApplicationRecord
end

class Document < ApplicationRecord
  include FileMounter

  def attachment: -> untyped
  def text: -> untyped
  def heading: -> String?
end
```

## Treat a column a concern macro passes to an unknown macro as replaced

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "accounts", force: :cascade do |t|
    t.string "token"
    t.string "name"
  end
end
```

`app/models/concerns/encrypted.rb`

```ruby
module Encrypted
  extend ActiveSupport::Concern

  class_methods do
    def encrypted(*names) = attr_encrypted(*names)
  end
end
```

```ruby
class ApplicationRecord; end

class Account < ApplicationRecord
  include Encrypted
  encrypted :token

  def secret = token

  def label = name
end
```

### result

```rbs
class Account < ApplicationRecord
  include Encrypted

  def secret: -> untyped
  def label: -> String?
end

class ApplicationRecord
end
```

## Treat a column passed to a source macro with a validation-like name as replaced

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "articles", force: :cascade do |t|
    t.string "slug"
    t.string "title"
  end
end
```

`app/models/concerns/slugged.rb`

```ruby
module Slugged
  extend ActiveSupport::Concern

  class_methods do
    def slugs(*names) = validates_slug(*names)

    def validates_slug(name) = define_method(name) { super().to_s.parameterize }
  end
end
```

```ruby
class ApplicationRecord; end

class Article < ApplicationRecord
  include Slugged
  slugs :slug

  def path = slug

  def heading = title
end
```

### result

```rbs
class ApplicationRecord
end

class Article < ApplicationRecord
  include Slugged

  def path: -> untyped
  def heading: -> String?
end
```

## Keep a column a concern macro only reads in a position it does not define

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "settings", force: :cascade do |t|
    t.integer "retention_seconds"
  end
end
```

`app/models/concerns/duration_attribute.rb`

```ruby
module DurationAttribute
  extend ActiveSupport::Concern

  class_methods do
    def duration_reader(virtual_attribute, source_attribute)
      define_method(virtual_attribute) do
        durations[virtual_attribute] || format_duration(source_attribute)
      end
    end

    def duration_writer(virtual_attribute, source_attribute, parameters = {})
      duration_reader(virtual_attribute, source_attribute)

      define_method("#{virtual_attribute}=") do |value|
        assign_attributes(source_attribute => value.to_i)
      end

      validates virtual_attribute, allow_nil: true, duration: { message: parameters[:message] }
    end

    alias_method :duration_attr, :duration_writer
  end
end
```

```ruby
class ApplicationRecord; end

class Setting < ApplicationRecord
  include DurationAttribute
  duration_writer :retention_in_words, :retention_seconds

  def seconds = retention_seconds
end
```

### result

```rbs
class ApplicationRecord
end

class Setting < ApplicationRecord
  include DurationAttribute

  def seconds: -> Integer?
end
```

## Treat only the column bound to the defining parameter of a concern macro as replaced

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "posts", force: :cascade do |t|
    t.string "source"
    t.string "cover"
  end
end
```

`app/models/concerns/covered.rb`

```ruby
module Covered
  extend ActiveSupport::Concern

  class_methods do
    def covers(source, target) = mount_cover(source, target)

    def mount_cover(source, target)
      define_method(target) { public_send(source) }
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  include Covered
  covers :source, :cover

  def original = source

  def picture = cover
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  include Covered

  def original: -> String?
  def picture: -> untyped
end
```

## A guarded read narrows what the call infers when the reader's def is untyped

```yaml
rails_version: 7.1.0
```

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "auth_sources", force: :cascade do |t|
    t.string "type"
    t.string "account_password"
  end
end
```

```ruby
class ApplicationRecord; end

class AuthSource < ApplicationRecord
  def account_password = decode(read_attribute(:account_password))

  def decode(value) = Object.const_get(:Codec).call(value)
end

class AuthSourceLdap < AuthSource
  def guarded_bare
    use_bare(account_password) if account_password.present?
  end

  def guarded_self
    use_self(self.account_password) if self.account_password.present?
  end

  def use_bare(value) = value.size

  def use_self(value) = value.size
end
```

### result

```rbs
class ApplicationRecord
end

class AuthSource < ApplicationRecord
  def account_password: -> untyped
  def decode: (untyped value) -> untyped
end

class AuthSourceLdap < AuthSource
  def guarded_bare: -> Integer?
  def guarded_self: -> Integer?
  def use_bare: (String value) -> Integer
  def use_self: (String value) -> Integer
end
```

## A column reader after its generated writer reads the written value

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "issues", force: :cascade do |t|
    t.integer "lft"
    t.decimal "amount", precision: 10, scale: 2
    t.date "due_on"
    t.string "title"
    t.string "subject"
  end
end
```

```ruby
class ApplicationRecord; end

class Issue < ApplicationRecord
  def written
    self.lft = rand(10)
    lft
  end

  def written_explicit_self
    self.title = "draft"
    self.title
  end

  def cast_to_column
    self.due_on = "2024-01-01"
    due_on
  end

  def cast_number_to_column
    self.amount = 1
    amount
  end

  def written_maybe_nil(flag)
    self.lft = flag ? 1 : nil
    lft
  end

  def after_reload
    self.lft = 1
    reload
    lft
  end

  def after_another_write
    self.lft = 1
    self.title = "x"
    lft
  end

  def subject=(value)
    super(value.presence)
  end

  def written_through_source_writer
    self.subject = "x"
    subject
  end
end
```

### result

```rbs
class ApplicationRecord
end

class Issue < ApplicationRecord
  def written: -> Integer
  def written_explicit_self: -> String
  def cast_to_column: -> Date
  def cast_number_to_column: -> BigDecimal
  def written_maybe_nil: (untyped flag) -> 1?
  def after_reload: -> Integer?
  def after_another_write: -> Integer?
  def subject=: (untyped value) -> String?
  def written_through_source_writer: -> String?
end
```
