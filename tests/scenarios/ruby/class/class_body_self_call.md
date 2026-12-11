# Ruby / Class / Class Body Self Call

## Call class << self singleton setter in same module body

### update

```ruby
module Utils
  class << self
    attr_accessor :default_parser
  end
  self.default_parser = 42
end
```

### result

```rbs
module Utils
  def self.default_parser: -> Integer?
  def self.default_parser=: (Integer default_parser) -> Integer
end
```

## Setter interaction with `self.y = v`

### update

```ruby
module Utils
  class << self
    attr_accessor :default_parser
  end
  self.default_parser = 42

  def self.param_depth_limit=(v)
    self.default_parser = v
  end
end
```

### result

```rbs
module Utils
  def self.default_parser: -> Integer?
  def self.default_parser=: (Integer default_parser) -> Integer
  def self.param_depth_limit=: (untyped v) -> untyped
end
```

## Call `SomeClass.x = y` in top-level class body

```yaml
known_issue: true
```

### update

```ruby
class Store
  class << self
    attr_accessor :registry
  end
end

Store.registry = {}

def read = Store.registry
```

### result

```rbs
class Object < BasicObject
  def read: -> Hash[untyped, untyped]?
end

class Store
  def self.registry: -> Hash[untyped, untyped]?
  def self.registry=: (Hash[untyped, untyped] registry) -> Hash[untyped, untyped]
end
```

## A singleton attr_accessor reader set outside the class body is nilable

### update

```ruby
class Level
  class << self
    attr_accessor :current
  end
end

Level.current = 3
```

### result

```rbs
class Level
  def self.current: -> Integer?
  def self.current=: (Integer current) -> Integer
end
```
