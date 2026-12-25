# Rails / Active Record / Model

## Model with multiple DSLs

```yaml
known_issue: true
```

### update

```ruby
class Product
  belongs_to :category
  has_many :reviews
  has_one :detail

  scope :available, -> { where(available: true) }
  scope :featured, -> { where(featured: true) }

  enum :status, { draft: 0, published: 1, archived: 2 }

  delegate :name, to: :category, prefix: true
end
```

### result

```rbs
class Product
  def category: -> Category
  def category=: (Category category) -> Category
  def build_category: (?Hash[String | Symbol, untyped] attributes) -> Category
  def create_category: (?Hash[String | Symbol, untyped] attributes) -> Category
  def create_category!: (?Hash[String | Symbol, untyped] attributes) -> Category
  def reviews: -> ActiveRecord::Associations::CollectionProxy[Review]
  def review_ids: -> Array[Integer]
  def review_ids=: (Array[Integer] review_ids) -> Array[Integer]
  def reviews=: (Array[Review] reviews) -> ActiveRecord::Associations::CollectionProxy[Review]
  def detail: -> Detail?
  def detail=: (Detail detail) -> Detail
  def build_detail: (?Hash[String | Symbol, untyped] attributes) -> Detail
  def create_detail: (?Hash[String | Symbol, untyped] attributes) -> Detail
  def create_detail!: (?Hash[String | Symbol, untyped] attributes) -> Detail
  def self.available: -> ActiveRecord::Relation[Product]
  def self.featured: -> ActiveRecord::Relation[Product]
  def status: -> String
  def self.statuses: -> Hash[String, untyped]
  def draft?: -> bool
  def draft!: -> bool
  def self.draft: -> ActiveRecord::Relation[Product]
  def published?: -> bool
  def published!: -> bool
  def self.published: -> ActiveRecord::Relation[Product]
  def archived?: -> bool
  def archived!: -> bool
  def self.archived: -> ActiveRecord::Relation[Product]
  def category_name: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
end
```

## Combine belongs_to and has_many

### update

```ruby
class Post
  belongs_to :author, class_name: "User"
  has_many :comments
  has_many :tags

  scope :recent, -> { order(created_at: :desc) }
end
```

### result

```rbs
class Post
  def author: -> User
  def author=: (User author) -> User
  def build_author: (?Hash[String | Symbol, untyped] attributes) -> User
  def create_author: (?Hash[String | Symbol, untyped] attributes) -> User
  def create_author!: (?Hash[String | Symbol, untyped] attributes) -> User
  def comments: -> ActiveRecord::Associations::CollectionProxy[Comment]
  def comment_ids: -> Array[Integer]
  def comment_ids=: (Array[Integer] comment_ids) -> Array[Integer]
  def comments=: (Array[Comment] comments) -> ActiveRecord::Associations::CollectionProxy[Comment]
  def tags: -> ActiveRecord::Associations::CollectionProxy[Tag]
  def tag_ids: -> Array[Integer]
  def tag_ids=: (Array[Integer] tag_ids) -> Array[Integer]
  def tags=: (Array[Tag] tags) -> ActiveRecord::Associations::CollectionProxy[Tag]
  def self.recent: -> ActiveRecord::Relation[Post]
end
```

## Keep plain methods with DSL methods

### update

```ruby
class Invoice
  belongs_to :customer
  has_many :line_items

  def total
    items = []
    items
  end

  def paid?
    items = []
    !items.empty?
  end
end
```

### result

```rbs
class Invoice
  def customer: -> Customer
  def customer=: (Customer customer) -> Customer
  def build_customer: (?Hash[String | Symbol, untyped] attributes) -> Customer
  def create_customer: (?Hash[String | Symbol, untyped] attributes) -> Customer
  def create_customer!: (?Hash[String | Symbol, untyped] attributes) -> Customer
  def line_items: -> ActiveRecord::Associations::CollectionProxy[LineItem]
  def line_item_ids: -> Array[Integer]
  def line_item_ids=: (Array[Integer] line_item_ids) -> Array[Integer]
  def line_items=: (Array[LineItem] line_items) -> ActiveRecord::Associations::CollectionProxy[LineItem]
  def total: -> [ ]
  def paid?: -> false
end
```

## Treat attribute and store_accessor as accessors

```yaml
known_issue: true
rails_version: 5.2.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Profile < ApplicationRecord
  attribute :nickname, :string
  store_accessor :settings, :theme, :locale
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Profile < ApplicationRecord
  def nickname: -> String?
  def nickname=: (String? nickname) -> String?
  def nickname_changed?: -> bool
  def nickname_previously_changed?: -> bool
  def saved_change_to_nickname?: -> bool
  def will_save_change_to_nickname?: -> bool
  def nickname_change: -> [String?, String?]?
  def nickname_was: -> String?
  def nickname_before_last_save: -> String?
  def nickname_in_database: -> String?
  def nickname_previous_change: -> Array[String?]?
  def nickname_change_to_be_saved: -> Array[String?]?
  def saved_change_to_nickname: -> Array[String?]?
  def nickname_will_change!: -> void
  def restore_nickname!: -> void
  def theme: -> untyped
  def theme=: (untyped theme) -> untyped
  def locale: -> untyped
  def locale=: (untyped locale) -> untyped
end
```

## Untyped attribute on AR model uses schema column type

```yaml
rails_version: 5.2.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema.define(version: 2024_01_01) do
  create_table "profiles", force: :cascade do |t|
    t.string "title"
  end
end
```

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Profile < ApplicationRecord
  attribute :title
end

def result = Profile.new.title
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Object < BasicObject
  def result: -> String?
end

class Profile < ApplicationRecord
end
```

## Apply encrypts normalizes and generates_token_for

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class User < ApplicationRecord
  encrypts :email
  has_encrypted :ssn
  normalizes :email, with: -> value { value&.strip }
  generates_token_for :password_reset
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class User < ApplicationRecord
  def ssn: -> untyped
  def ssn=: (untyped ssn) -> untyped
  def self.normalize_value_for: (Symbol name, untyped value) -> untyped
  def generate_token_for: (Symbol purpose) -> String
  def self.find_by_token_for: (Symbol purpose, String token) -> User?
  def self.find_by_token_for!: (Symbol purpose, String token) -> User
end
```

## Apply delegated_type convenience methods

```yaml
rails_version: 6.1.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Entry < ApplicationRecord
  delegated_type :entryable, types: %w[ Message Comment ]
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Entry < ApplicationRecord
  def entryable: -> (Comment | Message)
  def entryable=: ((Comment | Message) entryable) -> (Comment | Message)
  def entryable_class: -> Class
  def entryable_name: -> String
  def message?: -> bool
  def message: -> Message?
  def message_id: -> Integer?
  def self.messages: -> ActiveRecord::Relation[Entry]
  def comment?: -> bool
  def comment: -> Comment?
  def comment_id: -> Integer?
  def self.comments: -> ActiveRecord::Relation[Entry]
end
```

## Apply Rails 6.0 bulk persistence methods

```yaml
rails_version: 6.0.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base
  connects_to database: { writing: :primary }
end

class User < ApplicationRecord
  def self.bulk_insert(rows) = insert_all(rows)

  def self.bulk_upsert(rows) = upsert_all(rows)
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class User < ApplicationRecord
  def self.bulk_insert: (untyped rows) -> ActiveRecord::Result
  def self.bulk_upsert: (untyped rows) -> ActiveRecord::Result
end
```

## Rails 7.0 skips Rails 7.1 normalization and token helpers

```yaml
rails_version: 7.0.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class User < ApplicationRecord
  normalizes :email, with: -> value { value&.strip }
  generates_token_for :password_reset
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class User < ApplicationRecord
end
```

## Resolve Rails 7.1 normalize_value_for through self.class

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class User < ApplicationRecord
  normalizes :email, with: -> value { value&.strip }

  def normalized_literal = self.class.normalize_value_for(:email, "demo@example.com")
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class User < ApplicationRecord
  def self.normalize_value_for: (Symbol name, String value) -> String
  def normalized_literal: -> String
end
```

## Keep relation return for Rails 7.1 Arel chains

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Tag < ApplicationRecord
  class << self
    def matching_name(name) = where(arel_table[:name].lower.eq(arel_table.lower(name)))
  end
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Tag < ApplicationRecord
  def self.matching_name: (untyped name) -> ActiveRecord::Relation[Tag]
end
```

## Resolve update_attributes like update in Rails 6.0

```yaml
rails_version: 6.0.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end
class User < ApplicationRecord; end

#: (User user) -> bool
def persist(user) = user.update_attributes(name: "x")
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Object < BasicObject
  def persist: (User user) -> bool
end

class User < ApplicationRecord
end
```

## Keep update_attributes alias in Rails 5.2

```yaml
rails_version: 5.2.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end
class User < ApplicationRecord; end

#: (User user) -> bool
def persist(user) = user.update_attributes(name: "x")
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Object < BasicObject
  def persist: (User user) -> bool
end

class User < ApplicationRecord
end
```

## Apply ActiveRecord relation finder and builder class methods

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end

class A < ActiveRecord::Base
  def self.foo = find_or_initialize_by(key: "x")

  def self.bar = first

  def self.baz = [count, ids, pluck(:key), any?]

  def self.qux = where.not(key: nil).rewhere(key: "x").exists?

  def self.zap! = second!

  def self.each1 = find_each(batch_size: 10)
end
```

### result

```rbs
class A < ActiveRecord::Base
  def self.foo: -> A
  def self.bar: -> A?
  def self.baz: -> [Integer, Array[Integer], Array[untyped], bool]
  def self.qux: -> bool
  def self.zap!: -> A
  def self.each1: -> Enumerator[A]
end

class ActiveRecord::Base
end
```

## find returns the model type

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema.define(version: 2024_01_01) do
  create_table "posts" do |t|
    t.string "title"
    t.integer "author_id"
  end
end
```

```ruby
class Post < ApplicationRecord
end

class PostService
  def find_post(id) = Post.find(id)
  def find_and_title(id) = Post.find(id).title
end
```

### result

```rbs
class Post < ApplicationRecord
end

class PostService
  def find_post: (untyped id) -> Post
  def find_and_title: (untyped id) -> String?
end
```

## find with many ids returns Array[Model]

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema.define(version: 2024_01_01) do
  create_table "posts" do |t|
    t.string "title"
  end
end
```

```ruby
class Post < ApplicationRecord
end

class PostService
  def find_array = Post.find([1, 2, 3])
  def find_many = Post.find(1, 2, 3)
  def find_splat_single = Post.find(*[1])
  def first_n = Post.first(5)
  def last_n = Post.last(3)
end
```

### result

```rbs
class Post < ApplicationRecord
end

class PostService
  def find_array: -> Array[Post]
  def find_many: -> Array[Post]
  def find_splat_single: -> Post
  def first_n: -> Array[Post]
  def last_n: -> Array[Post]
end
```

## find with a multi-element splat returns Array[Model]

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema.define(version: 2024_01_01) do
  create_table "posts" do |t|
    t.string "title"
  end
end
```

```ruby
class Post < ApplicationRecord
end

class PostService
  def find_splat_many = Post.find(*[1, 2])
end
```

### result

```rbs
class Post < ApplicationRecord
end

class PostService
  def find_splat_many: -> Array[Post]
end
```

## Associations inside with_options

### update

```ruby
class Order
  with_options dependent: :destroy do
    has_many :items
    has_one :invoice
  end
end
```

### result

```rbs
class Order
  def items: -> ActiveRecord::Associations::CollectionProxy[Item]
  def item_ids: -> Array[Integer]
  def item_ids=: (Array[Integer] item_ids) -> Array[Integer]
  def items=: (Array[Item] items) -> ActiveRecord::Associations::CollectionProxy[Item]
  def invoice: -> Invoice?
  def invoice=: (Invoice invoice) -> Invoice
  def build_invoice: (?Hash[String | Symbol, untyped] attributes) -> Invoice
  def create_invoice: (?Hash[String | Symbol, untyped] attributes) -> Invoice
  def create_invoice!: (?Hash[String | Symbol, untyped] attributes) -> Invoice
end
```

## Nested associations inside with_options

### update

```ruby
class Project
  with_options dependent: :destroy do
    with_options inverse_of: :project do
      has_many :tasks
      has_one :owner, class_name: 'User'
    end
  end
end
```

### result

```rbs
class Project
  def tasks: -> ActiveRecord::Associations::CollectionProxy[Task]
  def task_ids: -> Array[Integer]
  def task_ids=: (Array[Integer] task_ids) -> Array[Integer]
  def tasks=: (Array[Task] tasks) -> ActiveRecord::Associations::CollectionProxy[Task]
  def owner: -> User?
  def owner=: (User owner) -> User
  def build_owner: (?Hash[String | Symbol, untyped] attributes) -> User
  def create_owner: (?Hash[String | Symbol, untyped] attributes) -> User
  def create_owner!: (?Hash[String | Symbol, untyped] attributes) -> User
end
```

## Direct Active Record class queries return Relation or Model

### update

```ruby
class Post < ApplicationRecord
  belongs_to :author, class_name: 'User'
end

class PostManager
  def recent_posts = Post.where(published: true)
  def find_post(id) = Post.find(id)
  def find_many_posts = Post.find(1, 2)
  def find_posts_by_ids = Post.find([1, 2])
  def first_post = Post.first
  def post_count = Post.count
  def any_posts? = Post.exists?
end
```

### result

```rbs
class Post < ApplicationRecord
  def author: -> User
  def author=: (User author) -> User
  def build_author: (?Hash[String | Symbol, untyped] attributes) -> User
  def create_author: (?Hash[String | Symbol, untyped] attributes) -> User
  def create_author!: (?Hash[String | Symbol, untyped] attributes) -> User
end

class PostManager
  def recent_posts: -> ActiveRecord::Relation[Post]
  def find_post: (untyped id) -> Post
  def find_many_posts: -> Array[Post]
  def find_posts_by_ids: -> Array[Post]
  def first_post: -> Post?
  def post_count: -> Integer
  def any_posts?: -> bool
end
```

## Scope methods chain on Relation

### update

```ruby
class Article < ApplicationRecord
  scope :published, -> { where(published: true) }
  scope :recent, -> { order(created_at: :desc) }
end

class ArticleFinder
  def published_recent = Article.published.recent
end
```

### result

```rbs
class Article < ApplicationRecord
  def self.published: -> ActiveRecord::Relation[Article]
  def self.recent: -> ActiveRecord::Relation[Article]
end

class ArticleFinder
  def published_recent: -> ActiveRecord::Relation[Article]
end
```

## with_options passes class_name and optional to belongs_to

### update

```ruby
class Appeal < ApplicationRecord
  with_options class_name: 'Account', optional: true do
    belongs_to :approved_by_account
    belongs_to :rejected_by_account
  end
end
```

### result

```rbs
class Appeal < ApplicationRecord
  def approved_by_account: -> Account?
  def approved_by_account=: (Account approved_by_account) -> Account
  def build_approved_by_account: (?Hash[String | Symbol, untyped] attributes) -> Account
  def create_approved_by_account: (?Hash[String | Symbol, untyped] attributes) -> Account
  def create_approved_by_account!: (?Hash[String | Symbol, untyped] attributes) -> Account
  def rejected_by_account: -> Account?
  def rejected_by_account=: (Account rejected_by_account) -> Account
  def build_rejected_by_account: (?Hash[String | Symbol, untyped] attributes) -> Account
  def create_rejected_by_account: (?Hash[String | Symbol, untyped] attributes) -> Account
  def create_rejected_by_account!: (?Hash[String | Symbol, untyped] attributes) -> Account
end
```

## Rails 6.0 skips newer relation methods

```yaml
rails_version: 6.0.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Post < ApplicationRecord
  def self.strict_test = strict_loading
  def self.with_test = with(foo: "bar")
  def self.in_order_test = in_order_of(:status, ["draft", "published"])
  def self.invert_test = invert_where
  def self.excluding_test = excluding(first)
  def self.with_recursive_test = with_recursive(foo: "bar")
  def self.regroup_test = regroup(:category)
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Post < ApplicationRecord
  def self.strict_test: -> untyped
  def self.with_test: -> untyped
  def self.in_order_test: -> untyped
  def self.invert_test: -> untyped
  def self.excluding_test: -> untyped
  def self.with_recursive_test: -> untyped
  def self.regroup_test: -> untyped
end
```

## Rails 6.1 supports strict_loading

```yaml
rails_version: 6.1.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Post < ApplicationRecord
  def self.strict_test = strict_loading(true)
  def self.with_test = with(foo: "bar")
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Post < ApplicationRecord
  def self.strict_test: -> ActiveRecord::Relation[Post]
  def self.with_test: -> untyped
end
```

## Rails 7.0 supports in_order_of invert_where and excluding

```yaml
rails_version: 7.0.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Post < ApplicationRecord
  def self.with_test = with(foo: "bar")
  def self.in_order_test = in_order_of(:status, ["a", "b"])
  def self.invert_test = invert_where
  def self.excluding_test = excluding(first)
  def self.with_recursive_test = with_recursive(foo: "bar")
  def self.regroup_test = regroup(:category)
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Post < ApplicationRecord
  def self.with_test: -> untyped
  def self.in_order_test: -> ActiveRecord::Relation[Post]
  def self.invert_test: -> ActiveRecord::Relation[Post]
  def self.excluding_test: -> ActiveRecord::Relation[Post]
  def self.with_recursive_test: -> untyped
  def self.regroup_test: -> untyped
end
```

## Rails 7.1 supports with and regroup

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Post < ApplicationRecord
  def self.with_test = with(foo: "bar")
  def self.with_recursive_test = with_recursive(foo: "bar")
  def self.regroup_test = regroup(:category)
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Post < ApplicationRecord
  def self.with_test: -> ActiveRecord::Relation[Post]
  def self.with_recursive_test: -> untyped
  def self.regroup_test: -> ActiveRecord::Relation[Post]
end
```

## Rails 7.2 supports with_recursive

```yaml
rails_version: 7.2.0
```

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Post < ApplicationRecord
  def self.with_recursive_test = with_recursive(foo: "bar")
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Post < ApplicationRecord
  def self.with_recursive_test: -> ActiveRecord::Relation[Post]
end
```

## Grouped Active Record count returns grouped counts

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Post < ApplicationRecord
  def self.grouped_counts = group(:status).count
  def self.grouped_count_keys = group(:status).count.keys
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Post < ApplicationRecord
  def self.grouped_counts: -> Hash[untyped, Integer]
  def self.grouped_count_keys: -> Array[untyped]
end
```

## Serialized attributes use their declared type

### update

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "users", force: :cascade do |t|
    t.string "tags"
    t.string "position"
  end
end
```

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Position
  def line = 1
end

module SerializedAttributes
  extend ActiveSupport::Concern

  included do
    serialize :position, type: Position
  end
end

class User < ApplicationRecord
  serialize :tags, type: Array
  include SerializedAttributes

  def self.read_tags = new.tags
  def self.read_position = new.position
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Position
  def line: -> 1
end

module SerializedAttributes
  extend ActiveSupport::Concern
end

class User < ApplicationRecord
  include SerializedAttributes

  def tags: -> Array[untyped]
  def tags=: (Array[untyped] tags) -> Array[untyped]
  def position: -> Position
  def position=: (Position position) -> Position
  def self.read_tags: -> Array[untyped]
  def self.read_position: -> Position
end
```

## A serialized attribute with an untyped coder reads values the writes do not show

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class Role < ApplicationRecord
  serialize :perms, coder: PermsCoder

  def reset = self.perms = []
  def has?(perm) = !perms.nil? && perms.include?(perm)
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class Role < ApplicationRecord
  def perms: -> untyped
  def perms=: (untyped perms) -> untyped
  def reset: -> [ ]
  def has?: (untyped perm) -> untyped
end
```

## A serialized attribute without a type does not read as the raw schema column

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "imports", force: :cascade do |t|
    t.text "settings"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Import < ApplicationRecord
  serialize :settings

  def a = settings
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Import < ApplicationRecord
  def settings: -> untyped
  def settings=: (untyped settings) -> untyped
  def a: -> untyped
end
```

## An untyped serialized attribute keeps its accessors beside known columns

```yaml
rails_version: 7.1.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "queries", force: :cascade do |t|
    t.text "filters"
    t.text "column_names"
    t.string "name"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Query < ApplicationRecord
  serialize :filters
  serialize :column_names
  serialize :options, Hash

  def use = [filters, column_names, name, self[:filters]]
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Query < ApplicationRecord
  def filters: -> untyped
  def filters=: (untyped filters) -> untyped
  def column_names: -> untyped
  def column_names=: (untyped column_names) -> untyped
  def options: -> untyped
  def options=: (untyped options) -> untyped
  def use: -> [untyped, untyped, String?, untyped]
end
```

## A def after an untyped serialize replaces the accessor and super reaches serialize

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "queries", force: :cascade do |t|
    t.text "filters"
    t.text "column_names"
    t.text "sort"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Query < ApplicationRecord
  serialize :filters
  serialize :column_names
  serialize :sort

  def column_names=(names)
    super(names)
  end

  def filters = 1
  def sort = super
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Query < ApplicationRecord
  def filters: -> 1
  def filters=: (untyped filters) -> untyped
  def column_names: -> untyped
  def column_names=: (untyped names) -> untyped
  def sort: -> untyped
  def sort=: (untyped sort) -> untyped
end
```

## A typed serialized attribute replaces the schema column accessors

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "webhooks", force: :cascade do |t|
    t.string "url", null: false
    t.text "events"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Webhook < ApplicationRecord
  serialize :events, coder: YAML, type: Array

  def a = events
  def b = url
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Webhook < ApplicationRecord
  def events: -> Array[untyped]
  def events=: (Array[untyped] events) -> Array[untyped]
  def a: -> Array[untyped]
  def b: -> String
end
```

## A def after serialize replaces the accessor and reaches its type with super

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "hook_logs", force: :cascade do |t|
    t.text "request_headers"
    t.text "response_headers"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class HookLog < ApplicationRecord
  serialize :request_headers, type: Hash
  serialize :response_headers, type: Hash

  def request_headers = super.merge("X-Token" => "[REDACTED]")
  def response_headers = 1
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class HookLog < ApplicationRecord
  def request_headers: -> Hash[untyped, untyped]
  def request_headers=: (Hash[untyped, untyped] request_headers) -> Hash[untyped, untyped]
  def response_headers: -> 1
  def response_headers=: (Hash[untyped, untyped] response_headers) -> Hash[untyped, untyped]
end
```

## A def after serialize leaves the stored value its serialized type

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "hook_logs", force: :cascade do |t|
    t.text "request_headers"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class HookLog < ApplicationRecord
  serialize :request_headers, type: Hash

  def request_headers = self[:request_headers].merge("X-Token" => "[REDACTED]")
  def stored = self[:request_headers]
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class HookLog < ApplicationRecord
  def request_headers: -> Hash[untyped, untyped]
  def request_headers=: (Hash[untyped, untyped] request_headers) -> Hash[untyped, untyped]
  def stored: -> Hash[untyped, untyped]
end
```

## Preserve explicit methods for serialized attributes

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class SourceSerializedAttribute < ApplicationRecord
  serialize :payload, type: Array

  def payload = :source_payload
end

module RbsSerializedAttribute
  extend ActiveSupport::Concern

  included do
    serialize :payload, type: Array
  end
end

class RbsSerializedAttributeRecord < ApplicationRecord
  include RbsSerializedAttribute

  #: () -> Symbol
  def payload = :rbs_payload

  #: (String payload) -> Symbol
  def payload=(payload) = :rbs_payload
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

module RbsSerializedAttribute
  extend ActiveSupport::Concern
end

class RbsSerializedAttributeRecord < ApplicationRecord
  include RbsSerializedAttribute

  def payload: -> Symbol
  def payload=: (String payload) -> Symbol
end

class SourceSerializedAttribute < ApplicationRecord
  def payload: -> :source_payload
  def payload=: (Array[untyped] payload) -> Array[untyped]
end
```

## Serialized attributes without a declared type stay unknown

### update

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

module UnspecifiedSerializedAttribute
  extend ActiveSupport::Concern

  included do
    serialize :payload
  end
end

class User < ApplicationRecord
  include UnspecifiedSerializedAttribute

  def self.read_payload = new.payload
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

module UnspecifiedSerializedAttribute
  extend ActiveSupport::Concern
end

class User < ApplicationRecord
  include UnspecifiedSerializedAttribute

  def payload: -> untyped
  def payload=: (untyped payload) -> untyped
  def self.read_payload: -> untyped
end
```

## Fully qualified serialized types apply from a concern

### update

### file: db/schema.rb

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "draft_notes", force: :cascade do |t|
    t.text "position"
    t.text "original_position"
    t.text "change_position"
  end
end
```

### file: lib/gitlab/diff/position.rb

```ruby
module Gitlab
  module Diff
    class Position
      def complete? = true
      def diff_file = "file"
    end
  end
end
```

### file: app/models/concerns/diff_positionable_note.rb

```ruby
module DiffPositionableNote
  extend ActiveSupport::Concern

  included do
    serialize :original_position, type: Gitlab::Diff::Position
    serialize :position, type: Gitlab::Diff::Position
    serialize :change_position, type: Gitlab::Diff::Position
  end
end
```

```ruby
class ActiveRecord::Base; end
class ApplicationRecord < ActiveRecord::Base; end

class DraftNote < ApplicationRecord
  include DiffPositionableNote

  def self.position_complete = new.position&.complete?
  def self.original_position_diff_file = new.original_position&.diff_file
  def self.change_position_complete = new.change_position&.complete?
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

class DraftNote < ApplicationRecord
  include DiffPositionableNote

  def self.position_complete: -> true
  def self.original_position_diff_file: -> "file"
  def self.change_position_complete: -> true
end
```

## A scalar find on a model from another file returns the model

```yaml
rails_version: 7.1.0
```

### update

### file: app/models/entry.rb

```ruby
class Entry < ApplicationRecord
end
```

```ruby
class EntryLookup
  def first_entry
    Entry.find(1)
  end
end
```

### result

```rbs
class EntryLookup
  def first_entry: -> Entry
end
```

## STI subclass queries return the subclass and read parent columns

```yaml
rails_version: 7.1.0
```

### update

### file: db/schema.rb

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "posts", force: :cascade do |t|
    t.string "type"
    t.string "title", null: false
  end
end
```

### file: app/models/post.rb

```ruby
class Post < ApplicationRecord
end
```

### file: app/models/featured_post.rb

```ruby
class FeaturedPost < Post
end
```

```ruby
class FeaturedPosts
  def all_featured = FeaturedPost.where(id: 1)
  def first_featured = FeaturedPost.first
  def featured_title = FeaturedPost.new.title
  def sti_type = FeaturedPost.new.type
end
```

### result

```rbs
class FeaturedPosts
  def all_featured: -> ActiveRecord::Relation[FeaturedPost]
  def first_featured: -> FeaturedPost?
  def featured_title: -> String
  def sti_type: -> String?
end
```

## Delegate to associations reads schema column types

```yaml
rails_version: 7.1.0
```

### update

### file: db/schema.rb

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "accounts", force: :cascade do |t|
    t.string "name"
    t.string "email", null: false
  end
  create_table "profiles", force: :cascade do |t|
    t.bigint "post_id"
    t.string "bio", null: false
  end
  create_table "posts", force: :cascade do |t|
    t.bigint "account_id", null: false
  end
end
```

### file: app/models/account.rb

```ruby
class Account < ApplicationRecord
end
```

### file: app/models/profile.rb

```ruby
class Profile < ApplicationRecord
end
```

```ruby
class Post < ApplicationRecord
  belongs_to :account
  has_one :profile
  delegate :name, :email, to: :account, prefix: true
  delegate :bio, to: :profile, allow_nil: true
end
```

### result

```rbs
class Post < ApplicationRecord
  def account: -> Account
  def account=: (Account account) -> Account
  def build_account: (?Hash[String | Symbol, untyped] attributes) -> Account
  def create_account: (?Hash[String | Symbol, untyped] attributes) -> Account
  def create_account!: (?Hash[String | Symbol, untyped] attributes) -> Account
  def profile: -> Profile?
  def profile=: (Profile profile) -> Profile
  def build_profile: (?Hash[String | Symbol, untyped] attributes) -> Profile
  def create_profile: (?Hash[String | Symbol, untyped] attributes) -> Profile
  def create_profile!: (?Hash[String | Symbol, untyped] attributes) -> Profile
  def account_name: -> String?
  def account_email: -> String
  def bio: -> String?
end
```

## Store accessors stay untyped

```yaml
rails_version: 7.1.0
```

### update

### file: app/models/post.rb

```ruby
class Post < ApplicationRecord
  store :data, accessors: [:color, :size], coder: JSON
end
```

```ruby
class PostStore
  def color = Post.new.color
  def size = Post.new.size
end
```

### result

```rbs
class PostStore
  def color: -> untyped
  def size: -> untyped
end
```

## Attribute API types map to accessor types

```yaml
rails_version: 7.1.0
```

### update

### file: app/models/post.rb

```ruby
class Post < ApplicationRecord
  attribute :weight, :float
  attribute :due_on, :date
  attribute :price, :decimal
  attribute :flag, :boolean
  attribute :labels, :string, array: true
end
```

```ruby
class PostAttributes
  def weight = Post.new.weight
  def due_on = Post.new.due_on
  def price = Post.new.price
  def flag = Post.new.flag
  def labels = Post.new.labels
end
```

### result

```rbs
class PostAttributes
  def weight: -> Float?
  def due_on: -> Date?
  def price: -> BigDecimal?
  def flag: -> bool?
  def labels: -> Array[String]?
end
```

## normalize_value_for returns the normalized value type

```yaml
rails_version: 7.1.0
```

### update

### file: app/models/post.rb

```ruby
class Post < ApplicationRecord
  normalizes :title, with: ->(title) { title.strip }
end
```

```ruby
class PostTitles
  def normalized = Post.normalize_value_for(:title, " a ")
end
```

### result

```rbs
class PostTitles
  def normalized: -> String
end
```

## sole and find_sole_by are unresolved before Rails 7.0

```yaml
rails_version: 6.1.0
```

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base
  def self.only = sole

  def self.only_by(name) = find_sole_by(name: name)

  def self.only_active = where(active: true).sole
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
  def self.only: -> untyped
  def self.only_by: (untyped name) -> untyped
  def self.only_active: -> untyped
end
```

## sanitize_sql returns nil for blank conditions

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base
  def self.by_name(value) = sanitize_sql(["name = ?", value])

  def self.raw = sanitize_sql_for_conditions("name = 'a'")
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
  def self.by_name: (untyped value) -> String?
  def self.raw: -> String?
end
```

## primary_key can be composite or nil in Rails 7.1

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base
  def self.key = primary_key
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
  def self.key: -> (String | Array[String])?
end
```

## primary_key can be nil before Rails 7.1

```yaml
rails_version: 7.0.0
```

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base
  def self.key = primary_key
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
  def self.key: -> String?
end
```

## connects_to takes keywords and returns connection pools

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end

class ApplicationRecord < ActiveRecord::Base
  connects_to database: { writing: :primary }

  def self.setup = connects_to(database: { writing: :primary })

  def self.sharded = connects_to(shards: { default: { writing: :primary } })
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
  def self.setup: -> Array[ActiveRecord::ConnectionAdapters::ConnectionPool]
  def self.sharded: -> Array[ActiveRecord::ConnectionAdapters::ConnectionPool]
end
```

## connected_to returns its block's value

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end

class ApplicationRecord < ActiveRecord::Base
end

module ReplicaHelper
  def with_replica(&block)
    if ENV["REPLICA"]
      ApplicationRecord.connected_to(role: :reading, &block)
    else
      yield
    end
  end
end

class Report
  include ReplicaHelper

  def eligible? = with_replica { [1, 2].all?(&:positive?) }

  def label = ApplicationRecord.connected_to(role: :reading) { "label" }
end
```

### result

```rbs
class ActiveRecord::Base
end

class ApplicationRecord < ActiveRecord::Base
end

module ReplicaHelper
  def with_replica: () ?{ (?) -> untyped } -> untyped
end

class Report
  include ReplicaHelper

  def eligible?: -> bool
  def label: -> "label"
end
```

## Batch methods return nil with a block and an enumerator without one

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end

class Item < ActiveRecord::Base
  def self.each_item = find_each { |item| item }

  def self.each_open = where(open: true).find_each { |item| item }

  def self.each_batch = where(open: true).find_in_batches { |batch| batch }

  def self.each_relation = where(open: true).in_batches { |relation| relation }

  def self.enumerator = where(open: true).find_each
end
```

### result

```rbs
class ActiveRecord::Base
end

class Item < ActiveRecord::Base
  def self.each_item: -> nil
  def self.each_open: -> nil
  def self.each_batch: -> nil
  def self.each_relation: -> nil
  def self.enumerator: -> Enumerator[Item]
end
```

## Batch methods on a relation chain from another file return nil with a block

```yaml
rails_version: 7.1.0
```

### update

### file: app/models/item.rb

```ruby
class Item < ActiveRecord::Base
end
```

```ruby
class Sweeper
  def each_item
    Item.where(open: true).order(:id).find_each do |item|
      item
    end
  end

  def each_batch = Item.where(open: true).order(:id).find_in_batches { |batch| batch }

  def each_relation = Item.where(open: true).order(:id).in_batches { |relation| relation }

  def enumerator = Item.where(open: true).order(:id).find_each
end
```

### result

```rbs
class Sweeper
  def each_item: -> nil
  def each_batch: -> nil
  def each_relation: -> nil
  def enumerator: -> Enumerator[Item]
end
```
