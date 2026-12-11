# Rails / Active Model Serializers

## Apply attributes from macro and initialize super keywords

```yaml
known_issue: true
```

### update

```ruby
class ActiveModelSerializers::Model; end

class A::B < ActiveModelSerializers::Model
  attributes :x, :y, :z, :item

  def initialize(item, attrs)
    @item = item

    super(
      x: 'x',
      y: 123,
      z: nil,
    )
  end
end
```

### result

```rbs
class A::B < ActiveModelSerializers::Model
  def x: -> String
  def x=: (String x) -> String
  def y: -> Integer
  def y=: (Integer y) -> Integer
  def z: -> nil
  def z=: (nil z) -> nil
  def item: -> untyped
  def item=: (untyped item) -> untyped
  def initialize: (untyped item, untyped attrs) -> void
end

class ActiveModelSerializers::Model
end
```

## Apply super keywords through string-like helpers

### update

```ruby
class ActiveModelSerializers::Model; end

class A::B < ActiveModelSerializers::Model
  attributes :x, :y, :z, :item

  def initialize(item, attrs)
    @item = item

    super(
      x: foo(attrs['x']),
      y: foo(attrs['y']),
      z: nil,
    )
  end

  def foo(s) = s.strip[0, 10]
end
```

### result

```rbs
class A::B < ActiveModelSerializers::Model
  def x: -> untyped
  def x=: (untyped x) -> untyped
  def y: -> untyped
  def y=: (untyped y) -> untyped
  def z: -> nil
  def z=: (nil z) -> nil
  def item: -> untyped
  def item=: (untyped item) -> untyped
  def initialize: (untyped item, untyped attrs) -> void
  def foo: (untyped s) -> untyped
end

class ActiveModelSerializers::Model
end
```

## Attributes assigned through super in initialize stay untyped

### update

```ruby
class ActiveModelSerializers::Model; end

class A::B < ActiveModelSerializers::Model
  attributes :x, :y, :z, :item

  def initialize(item, attrs)
    @data = attrs
    @item = item

    super(
      x: foo(attrs['x']),
      y: foo(attrs['y']),
      z: attrs['z']&.to_datetime,
    )
  end

  def mark!
    @data['z'] = self.z = Time.now.utc
  end

  def foo(s) = s.strip[0, 10]
end
```

### result

```rbs
class A::B < ActiveModelSerializers::Model
  def x: -> untyped
  def x=: (untyped x) -> untyped
  def y: -> untyped
  def y=: (untyped y) -> untyped
  def z: -> untyped
  def z=: (untyped z) -> untyped
  def item: -> untyped
  def item=: (untyped item) -> untyped
  def initialize: (untyped item, untyped attrs) -> void
  def mark!: -> Time
  def foo: (untyped s) -> untyped
end

class ActiveModelSerializers::Model
end
```

## present? returns bool in Rails context

### update

```ruby
class ActiveModelSerializers::Model; end

class A::B < ActiveModelSerializers::Model
  attributes :z

  def initialize(attrs)
    super(
      z: attrs['z']&.to_datetime,
    )
  end

  def ok? = z.present?
end
```

### result

```rbs
class A::B < ActiveModelSerializers::Model
  def z: -> untyped
  def z=: (untyped z) -> untyped
  def initialize: (untyped attrs) -> void
  def ok?: -> bool
end

class ActiveModelSerializers::Model
end
```

## Resolve ActiveModel::Serializer object; associations define no readers

### update

```rbs
class Item
  def x: -> "x"
end

class User
  def ok?: -> true
  def item: -> Item
  def items: -> Array[Item]
end

class ActiveModel::Serializer
end
```

```ruby
class ASerializer < ActiveModel::Serializer
  attributes :label
  belongs_to :item
  has_many :items

  def label = object.ok? ? "x" : "y"

  def item_name = object.item.x

  def first_item_name = items.first&.x
end
```

### result

```rbs
class ASerializer < ActiveModel::Serializer
  def label: -> ("x" | "y")
  def item_name: -> untyped
  def first_item_name: -> untyped
end
```

## Attributes DSL ivars do not take a class from their name

```yaml
known_issue: true
```

### update

```ruby
class ActiveModelSerializers::Model; end

class Account
  def name = "x"
end

class Presenter < ActiveModelSerializers::Model
  attributes :account, :label

  def initialize(account)
    super(account: account, label: "default")
  end
end
```

### result

```rbs
class Account
  def name: -> "x"
end

class ActiveModelSerializers::Model
end

class Presenter < ActiveModelSerializers::Model
  def account: -> untyped
  def account=: (untyped account) -> untyped
  def label: -> String
  def label=: (String label) -> String
  def initialize: (untyped account) -> void
end
```

## AMS model attributes in a concern included block resolve on the includer

### update

```ruby
class ActiveModelSerializers::Model; end

module Presentable
  extend ActiveSupport::Concern

  included do
    attributes :label
  end
end

class Row < ActiveModelSerializers::Model
  include Presentable
end

def result = Row.new.label
```

### result

```rbs
class ActiveModelSerializers::Model
end

class Object < BasicObject
  def result: -> untyped
end

module Presentable
  extend ActiveSupport::Concern
end

class Row < ActiveModelSerializers::Model
  include Presentable

  def label: -> untyped
end
```

## Serializer associations do not define readers

```yaml
rails_version: "8.1"
```

### update

```ruby
class ActiveModel::Serializer
end

class PostSerializer < ActiveModel::Serializer
  belongs_to :author
  has_one :cover
  has_many :comments

  def kind = :post
end
```

### result

```rbs
class ActiveModel::Serializer
end

class PostSerializer < ActiveModel::Serializer
  def kind: -> :post
end
```
