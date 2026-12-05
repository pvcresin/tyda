# Rails / Schema / Migrations

## Replay create_table from migrations

### update

`db/migrate/20240101000000_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
      t.string :slug, null: false
      t.integer :views, default: 0
      t.column :body, :text
      t.references :author
      t.references :subject, polymorphic: true, null: false
      t.timestamps
    end

    create_table :tokens, id: :uuid do |t|
      t.string :value
    end

    create_table :tags, id: false do |t|
      t.string :name
    end

    create_table :codes, primary_key: :code, id: :string do |t|
      t.boolean :active
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = id
  def b = title
  def c = slug
  def d = views
  def e = body
  def f = author_id
  def g = subject_id
  def h = subject_type
  def i = created_at
end

class Token < ApplicationRecord
  def a = id
end

class Tag < ApplicationRecord
  def a = name
end

class Code < ApplicationRecord
  def a = code
  def b = active
end
```

### result

```rbs
class ApplicationRecord
end

class Code < ApplicationRecord
  def a: -> String
  def b: -> bool?
end

class Post < ApplicationRecord
  def a: -> Integer
  def b: -> String?
  def c: -> String
  def d: -> Integer
  def e: -> String?
  def f: -> Integer?
  def g: -> Integer
  def h: -> String
  def i: -> ActiveSupport::TimeWithZone
end

class Tag < ApplicationRecord
  def a: -> String?
end

class Token < ApplicationRecord
  def a: -> String
end
```

## Apply later migrations in numeric order

### update

`db/migrate/2_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
      t.string :old_name
      t.string :obsolete
      t.integer :score
      t.string :state
      t.string :kind
    end
  end
end
```

`db/migrate/10_change_posts.rb`

```ruby
class ChangePosts < ActiveRecord::Migration[7.1]
  def change
    add_column :posts, :rating, :integer, null: false
    remove_column :posts, :obsolete, :string
    rename_column :posts, :old_name, :new_name
    change_column :posts, :score, :decimal
    change_column_null :posts, :state, false
    change_column_default :posts, :kind, from: nil, to: "basic"
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = rating
  def b = new_name
  def c = score
  def d = state
  def e = kind
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> Integer
  def b: -> String?
  def c: -> BigDecimal?
  def d: -> String
  def e: -> String
end
```

## Do not read a column removed by a later migration

### update

`db/migrate/2_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :obsolete
    end
  end
end
```

`db/migrate/10_remove_obsolete.rb`

```ruby
class RemoveObsolete < ActiveRecord::Migration[7.1]
  def change
    remove_column :posts, :obsolete, :string
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = obsolete
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> untyped
end
```

## Follow rename_table and drop_table

### update

`db/migrate/1_create_tables.rb`

```ruby
class CreateTables < ActiveRecord::Migration[7.1]
  def change
    create_table :entries do |t|
      t.string :title
    end
    create_table :drafts do |t|
      t.string :body
    end
  end
end
```

`db/migrate/2_rename_and_drop.rb`

```ruby
class RenameAndDrop < ActiveRecord::Migration[7.1]
  def change
    rename_table :entries, :articles
    drop_table :drafts
  end
end
```

```ruby
class ApplicationRecord; end

class Article < ApplicationRecord
  def a = title
end
```

### result

```rbs
class ApplicationRecord
end

class Article < ApplicationRecord
  def a: -> String?
end
```

## Replay add_reference, add_timestamps, and change_table

### update

`db/migrate/1_create_comments.rb`

```ruby
class CreateComments < ActiveRecord::Migration[7.1]
  def change
    create_table :comments do |t|
      t.string :body
      t.string :legacy
    end
  end
end
```

`db/migrate/2_extend_comments.rb`

```ruby
class ExtendComments < ActiveRecord::Migration[7.1]
  def change
    add_reference :comments, :post, null: false
    add_timestamps :comments

    change_table :comments do |t|
      t.integer :likes, default: 0
      t.remove :legacy
      t.rename :body, :content
      t.change :likes, :bigint
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Comment < ApplicationRecord
  def a = post_id
  def b = created_at
  def c = likes
  def d = content
end
```

### result

```rbs
class ApplicationRecord
end

class Comment < ApplicationRecord
  def a: -> Integer
  def b: -> ActiveSupport::TimeWithZone
  def c: -> Integer
  def d: -> String?
end
```

## Replay up and ignore down

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def up
    create_table :posts do |t|
      t.string :title
    end
  end

  def down
    drop_table :posts
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
end
```

## Replay legacy self.up with nullable timestamps

### update

`db/migrate/20090312194159_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[4.2]
  def self.up
    create_table :posts do |t|
      t.string :title
      t.timestamps
    end
  end

  def self.down
    drop_table :posts
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = created_at
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> ActiveSupport::TimeWithZone?
end
```

## Replay the up branch of reversible

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    reversible do |dir|
      dir.up do
        create_table :posts do |t|
          t.string :title
        end
      end
      dir.down do
        create_table :posts do |t|
          t.integer :title
        end
      end
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
end
```

## Leave a table altered by raw SQL untyped

### update

`db/migrate/1_create_tables.rb`

```ruby
class CreateTables < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
    create_table :users do |t|
      t.string :name
    end
  end
end
```

`db/migrate/2_alter_posts.rb`

```ruby
class AlterPosts < ActiveRecord::Migration[7.1]
  def up
    execute "ALTER TABLE posts ALTER COLUMN title TYPE integer USING 0"
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
end

class User < ApplicationRecord
  def a = name
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> untyped
end

class User < ApplicationRecord
  def a: -> String?
end
```

## Keep types after data-only SQL

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
  end
end
```

`db/migrate/2_backfill_posts.rb`

```ruby
class BackfillPosts < ActiveRecord::Migration[7.1]
  def up
    execute <<~SQL.squish
      UPDATE posts SET title = 'untitled' WHERE title IS NULL;
    SQL
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
end
```

## Join a statement on a computed table name into the tables that have its column

### update

`db/migrate/1_create_tables.rb`

```ruby
class CreateTables < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
      t.integer :position
      t.text :body
    end
    create_table :users do |t|
      t.string :name, null: false
      t.integer :position
    end
  end
end
```

`db/migrate/2_change_columns.rb`

```ruby
class ChangeColumns < ActiveRecord::Migration[7.1]
  def change
    [Post, User].each do |model|
      change_column model.table_name, :title, :text
      change_column model.table_name, :position, :string
      add_column model.table_name, :slug, :string
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
  def b = position
  def c = body
  def d = slug
end

class User < ApplicationRecord
  def a = name
  def b = position
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
  def b: -> untyped
  def c: -> String?
  def d: -> untyped
end

class User < ApplicationRecord
  def a: -> String
  def b: -> untyped
end
```

## Forget defaults after change_column_default on a computed column

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title, default: ""
      t.string :slug, null: false
      t.boolean :pinned, default: false
    end
  end
end
```

`db/migrate/2_reset_defaults.rb`

```ruby
class ResetDefaults < ActiveRecord::Migration[7.1]
  DEFAULTS = { "posts" => { "pinned" => true } }

  def up
    DEFAULTS.each do |table, defaults|
      defaults.each { |column, value| change_column_default(table, column, value) }
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
  def b = slug
  def c = pinned
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
  def b: -> String
  def c: -> bool?
end
```

## Skip a guarded statement whose column does not exist

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.text :comments
    end
  end
end
```

`db/migrate/2_rename_comment.rb`

```ruby
class RenameComment < ActiveRecord::Migration[7.1]
  def up
    rename_column :posts, :comment, :comments if column_exists?(:posts, :comment)
    change_column :drafts, :comments, :integer if table_exists?(:drafts)
  end
end
```

```ruby
class ApplicationRecord; end

class Draft < ApplicationRecord
  def a = comments
end

class Post < ApplicationRecord
  def a = comments
end
```

### result

```rbs
class ApplicationRecord
end

class Draft < ApplicationRecord
  def a: -> untyped
end

class Post < ApplicationRecord
  def a: -> String?
end
```

## Do not type columns added in a loop over computed names

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
  end
end
```

`db/migrate/2_add_translations.rb`

```ruby
class AddTranslations < ActiveRecord::Migration[7.1]
  def change
    %w[en ja].each do |locale|
      add_column :posts, "name_#{locale}", :string
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
  def b = name_ja
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
  def b: -> untyped
end
```

## Join a conditional change_column

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
      t.string :body
    end
  end
end
```

`db/migrate/2_maybe_change.rb`

```ruby
class MaybeChange < ActiveRecord::Migration[7.1]
  def up
    if ENV["CONVERT"]
      change_column :posts, :body, :integer
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
  def b = body
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
  def b: -> untyped
end
```

## Leave everything untyped after an unknown helper call

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
    install_audit_columns :posts
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> untyped
end
```

## Inline a helper defined in the migration

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
    add_counters
  end

  private

  def add_counters
    add_column :posts, :views, :integer, default: 0
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
  def b = views
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
  def b: -> Integer
end
```

## Prefer schema.rb over migrations

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "posts", force: :cascade do |t|
    t.integer "title"
  end
end
```

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> Integer?
end
```

## Run helpers from a module the migration includes

### update

`db/migrate/1_create_tables.rb`

```ruby
class CreateTables < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.integer :size
    end
    create_table :users do |t|
      t.string :name
    end
  end
end
```

`lib/shop/migration_helpers.rb`

```ruby
module Shop
  module MigrationHelpers
    def widen_column(table, column, type = :bigint)
      if transaction_open?
        raise 'widen_column can not run inside a transaction'
      end

      change_column table, column, type
    end
  end
end
```

`db/migrate/2_widen_sizes.rb`

```ruby
require Rails.root.join('lib', 'shop', 'migration_helpers')

class WidenSizes < ActiveRecord::Migration[7.1]
  include Shop::MigrationHelpers

  def up
    widen_column :posts, :size, :string
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = size
end

class User < ApplicationRecord
  def a = name
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
end

class User < ApplicationRecord
  def a: -> String?
end
```

## Leave every table untyped after a helper whose module cannot be found

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
  end
end
```

`db/migrate/2_rework_posts.rb`

```ruby
class ReworkPosts < ActiveRecord::Migration[7.1]
  include Vendor::MigrationTools

  def up
    rework :posts
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> untyped
end
```

## Keep other tables when a scenic view is created

### update

`Gemfile`

```ruby
source "https://rubygems.org"
gem "rails"
gem "scenic"
```

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
  end
end
```

`db/migrate/2_create_post_stats.rb`

```ruby
class CreatePostStats < ActiveRecord::Migration[7.1]
  def change
    create_view :post_stats, materialized: true
    add_index :post_stats, :post_id, unique: true
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
end
```

## Keep types after SQL that cannot change columns

### update

`Gemfile`

```ruby
source "https://rubygems.org"
gem "rails"
gem "pg"
```

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
  end
end
```

`db/migrate/2_fix_sequence.rb`

```ruby
class FixSequence < ActiveRecord::Migration[7.1]
  def up
    execute <<~SQL.squish
      BEGIN;
      LOCK TABLE posts IN EXCLUSIVE MODE;
      SELECT setval('posts_id_seq'::regclass, id) FROM posts ORDER BY id DESC LIMIT 1;
      COMMIT;
    SQL
    execute 'ALTER INDEX index_posts_on_title RENAME TO index_posts_title'
    execute <<~SQL
      CREATE OR REPLACE FUNCTION touch_title() RETURNS trigger AS $$
      BEGIN
        NEW.title := lower(NEW.title);
        RETURN NEW;
      END;
      $$ LANGUAGE plpgsql;
    SQL
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
end
```

## Apply with_options defaults to the statements in its block

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title
    end
    with_options null: false do
      add_column :posts, :slug, :string
      add_column :posts, :summary, :text, null: true
    end
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = slug
  def b = summary
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String
  def b: -> String?
end
```

## Read ALTER TABLE actions and SQL built by a relation

### update

`db/migrate/1_create_posts.rb`

```ruby
class CreatePosts < ActiveRecord::Migration[7.1]
  def change
    create_table :posts do |t|
      t.string :title, null: false
      t.integer :size, default: 0
      t.string :slug, null: false
    end
  end
end
```

`db/migrate/2_alter_posts.rb`

```ruby
class AlterPosts < ActiveRecord::Migration[7.1]
  def up
    execute "ALTER TABLE posts ALTER COLUMN title DROP NOT NULL, ALTER COLUMN size DROP DEFAULT"
    execute "ALTER TABLE posts ALTER COLUMN slug SET DEFAULT 'x', ADD CONSTRAINT slug_present CHECK (slug <> '')"
    execute Post.where(size: nil).arel.to_sql
  end
end
```

```ruby
class ApplicationRecord; end

class Post < ApplicationRecord
  def a = title
  def b = size
  def c = slug
end
```

### result

```rbs
class ApplicationRecord
end

class Post < ApplicationRecord
  def a: -> String?
  def b: -> Integer?
  def c: -> String
end
```
