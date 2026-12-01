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

## A def that overrides a column writer keeps its own parameter

```yaml
rails_version: 7.1.0
```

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
