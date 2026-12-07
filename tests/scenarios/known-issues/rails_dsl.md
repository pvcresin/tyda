# Known issues / Rails DSL

## A def written before serialize reaches the serialized type with super

```yaml
rails_version: 7.1.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "imports", force: :cascade do |t|
    t.text "options"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Import < ApplicationRecord
  def options = super

  serialize :options, type: Hash
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Import < ApplicationRecord
  def options: -> Hash[untyped, untyped]
  def options=: (Hash[untyped, untyped] options) -> Hash[untyped, untyped]
end
```

## A module method that checks nil? on a nullable column of its includer is bool

```yaml
rails_version: 7.1.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "issues", force: :cascade do |t|
    t.integer "parent_id"
  end
end
```

```ruby
module Traversing
  def root? = parent_id.nil?
end

class Issue < ApplicationRecord
  include Traversing
end

def names = p.derived?
```

### result

```rbs
class Issue < ApplicationRecord
  include Traversing
end

class Object < BasicObject
  def names: -> untyped
end

module Traversing
  def root?: -> bool
end
```

## read_attribute without a receiver reads the column type

```yaml
rails_version: 7.1.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "posts", force: :cascade do |t|
    t.string "title"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Post < ApplicationRecord
  def raw_title = read_attribute(:title)
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Post < ApplicationRecord
  def raw_title: -> String?
end
```

## An untyped column named like a built-in method reads the column

```yaml
rails_version: 7.1.0
```

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "downloads", force: :cascade do |t|
    t.column "count", "mystery"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Download < ApplicationRecord
  def a = count
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Download < ApplicationRecord
  def a: -> untyped
end
```

## A caller of a set_ method reads void wherever it is written

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Member < ApplicationRecord
  def set_label = label

  def read_early = set_label

  def label
    if @custom
      @custom
    else
      "default"
    end
  end

  def custom=(value)
    @custom = value
  end

  def read_late = set_label
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Member < ApplicationRecord
  def set_label: -> void
  def read_early: -> void
  def label: -> untyped
  def custom=: (untyped value) -> untyped
  def read_late: -> void
end
```

## A set_ method whose value another file uses is not void

```yaml
rails_version: 7.1.0
```

### update

### file: app/models/member.rb

```ruby
class Member < ApplicationRecord
  include Stamped

  def attributes_for = { stamp: set_stamp }
end
```

```ruby
module Stamped
  def set_stamp = mystery_call.frobnicate
end
```

### result

```rbs
module Stamped
  def set_stamp: -> untyped
end
```
