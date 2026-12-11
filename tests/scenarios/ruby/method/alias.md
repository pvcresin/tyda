# Ruby / Method / Alias

## alias keyword

### update

```ruby
class A
  def hello = "hello"

  alias hi hello
end
```

### result

```rbs
class A
  def hello: -> "hello"
  alias hi hello
end
```

## alias_method

### update

```ruby
class A
  def add(x, y) = x

  alias_method :plus, :add
end
```

### result

```rbs
class A
  def add: [X] (X x, untyped y) -> X
  alias plus add
end
```

## alias_method splatted name pair

### update

```ruby
class Entry
  PAIR = %i[target source]

  def source = "value"

  alias_method *PAIR

  def read = target
end
```

### result

```rbs
class Entry
  PAIR: [:target, :source]

  def source: -> "value"
  def read: -> "value"
  alias target source
end
```

## alias preserves parameters

### update

```ruby
class Item
  def pair(left, right) = [left, right]

  alias tuple pair

  def call_tuple = tuple("name", 1)
end
```

### result

```rbs
class Item
  def pair: [L, R] (L left, R right) -> [L, R]
  def call_tuple: -> [String, Integer]
  alias tuple pair
end
```

## alias_method preserves keywords

### update

```ruby
class Table
  def update(key, value:, **options)
    [key, value, options]
  end

  alias_method :merge_row, :update

  def call_merge = merge_row(:name, value: "A", extra: 1)
end
```

### result

```rbs
class Table
  def update: [K] (K key, value: String, **Integer options) -> [K, String, { extra: 1 }]
  def call_merge: -> [Symbol, String, { extra: 1 }]
  alias merge_row update
end
```

## alias preserves operator parameters

### update

```ruby
class Store
  def []=(key, value)
    value
  end

  alias write []=

  def call_write = write(:name, "A")
end
```

### result

```rbs
class Store
  def []=: [V] (Symbol key, V value) -> V
  def call_write: -> String
  alias write []=
end
```

## alias_method inside visibility wrapper

```yaml
known_issue: true
```

### update

```ruby
class Policy
  def allowed? = true

  private alias_method(:permitted?, :allowed?)

  def check = permitted?
end
```

### result

```rbs
class Policy
  def allowed?: -> true
  def check: -> true
  private def permitted?: -> true
end
```

## alias_method through static send

```yaml
known_issue: true
```

### update

```ruby
class Entry
  def source(value:) = value

  target = :copy
  send(:alias_method, target, :source)

  def read_copy = copy(value: "value")
end
```

### result

```rbs
class Entry
  def source: [V] (value: V) -> V
  def read_copy: -> "value"
  alias copy source
end
```

## alias_method through static receiver send

### update

```ruby
class Group
  class Item
    def name = "name"

    class << self
      def build = :item
    end
  end

  Item.send(:alias_method, :title, :name)
  Item.singleton_class.send(:alias_method, :create, :build)
end

def read_title = Group::Item.new.title
def read_create = Group::Item.create
```

### result

```rbs
class Group
end

class Group::Item
  def name: -> "name"
  def self.build: -> :item
  alias title name
  alias self.create self.build
end

class Object < BasicObject
  def read_title: -> "name"
  def read_create: -> :item
end
```

## alias resolves return type

### update

```ruby
class A
  def foo = "formatted"

  def bar = 42

  alias x foo
  alias y bar
end
```

### result

```rbs
class A
  def foo: -> "formatted"
  def bar: -> 42
  alias x foo
  alias y bar
end
```

## Resolve aliased name from call site

### update

```ruby
class AliasCall
  def source = "source"

  alias target source
  alias_method :also_target, :source

  def call_target = target
  def call_also_target = also_target
  def call_receiver = AliasCall.new.target
end
```

### result

```rbs
class AliasCall
  def source: -> "source"
  def call_target: -> "source"
  def call_also_target: -> "source"
  def call_receiver: -> "source"
  alias target source
  alias also_target source
end
```

## Alias singleton method

### update

```ruby
class A
  class << self
    def build = "instance"

    alias create build
  end
end
```

### result

```rbs
class A
  def self.build: -> "instance"
  alias self.create self.build
end
```

## Alias singleton method with parameters

### update

```ruby
class Builder
  class << self
    def build(name) = name

    alias create build
  end

  def call = Builder.create("box")
end
```

### result

```rbs
class Builder
  def self.build: [N] (N name) -> N
  def call: -> String
  alias self.create self.build
end
```

## alias_method on a constant receiver lands on that class

### update

```ruby
class Bar
  def to_s = "b"
end

class Foo
  Bar.alias_method(:new_to_s, :to_s)
end

def f = Bar.new.new_to_s
```

### result

```rbs
class Bar
  def to_s: -> "b"
  alias new_to_s to_s
end

class Foo
end

class Object < BasicObject
  def f: -> "b"
end
```

## alias_method keeps the definition it captured before a redefinition

### update

```ruby
class AliasBase
  def value = 1
end

class InheritedAliasChain < AliasBase
  alias_method :original_value, :value

  def value = rand > 0.5 ? original_value : "s"
end

class UnknownAliasChain
  alias_method :original_value, :value

  def value = rand > 0.5 ? original_value : "s"
end
```

### result

```rbs
class AliasBase
  def value: -> 1
end

class InheritedAliasChain < AliasBase
  def value: -> (1 | "s")
  alias original_value value
end

class UnknownAliasChain
  def value: -> untyped
  alias original_value value
end
```

## alias_method inside class << self aliases a class method

### update

```ruby
class Foo
  def self.find = 1

  class << self
    alias_method :lookup, :find
  end
end
```

### result

```rbs
class Foo
  def self.find: -> 1
  alias self.lookup self.find
end
```

## self.alias_method aliases an instance method

### update

```ruby
class Foo
  def run = 1
  self.alias_method :execute, :run
end
```

### result

```rbs
class Foo
  def run: -> 1
  alias execute run
end
```

## alias_method accepts string names

### update

```ruby
class Foo
  def run = 1
  alias_method "execute", "run"
end
```

### result

```rbs
class Foo
  def run: -> 1
  alias execute run
end
```

## alias of an attr_reader keeps the reader

### update

```ruby
class Foo
  def initialize = @value = 1
  attr_reader :value
  alias current value
end
```

### result

```rbs
class Foo
  def initialize: -> void
  def value: -> 1
  alias current value
end
```

## Implicit super reaches a method aliased in the superclass

### update

```ruby
class Base
  def value = 42
end

class Middle < Base
  alias label value
end

class Leaf < Middle
  def label = super
end
```

### result

```rbs
class Base
  def value: -> 42
end

class Leaf < Middle
  def label: -> 42
end

class Middle < Base
  def label: -> 42
end
```
