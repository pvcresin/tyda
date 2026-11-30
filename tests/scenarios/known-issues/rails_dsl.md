# Known issues / Rails DSL

## A def written before serialize reaches the serialized type with super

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
