# Ruby / Class / Struct New

## Constant assignment pattern

```yaml
known_issue: true
```

### update

```ruby
Point = Struct.new(:x, :y)
```

### result

```rbs
class Point < Struct[untyped]
  def x: -> untyped
  def x=: (untyped x) -> untyped
  def y: -> untyped
  def y=: (untyped y) -> untyped
  def initialize: (?untyped x, ?untyped y) -> void
  def self.members: -> Array[:x | :y]
end
```

## Inheritance pattern

```yaml
known_issue: true
```

### update

```ruby
class Line < Struct.new(:start_point, :end_point)
  def length = 42
end
```

### result

```rbs
class Line < Struct[untyped]
  def start_point: -> untyped
  def start_point=: (untyped start_point) -> untyped
  def end_point: -> untyped
  def end_point=: (untyped end_point) -> untyped
  def initialize: (?untyped start_point, ?untyped end_point) -> void
  def self.members: -> Array[:end_point | :start_point]
  def length: -> 42
end
```

## keyword_init: true

```yaml
known_issue: true
```

### update

```ruby
Config = Struct.new(:host, :port, keyword_init: true)
```

### result

```rbs
class Config < Struct[untyped]
  def host: -> untyped
  def host=: (untyped host) -> untyped
  def port: -> untyped
  def port=: (untyped port) -> untyped
  def initialize: (?host: untyped, ?port: untyped) -> void
  def self.members: -> Array[:host | :port]
end
```

## keyword_init call sites update members

```yaml
known_issue: true
```

### update

```ruby
Option = Struct.new(:name, :value, keyword_init: true)

def option_name = Option.new(name: "level", value: 1).name
def option_value = Option.new(name: "level", value: 1).value
```

### result

```rbs
class Object < BasicObject
  def option_name: -> String
  def option_value: -> Integer
end

class Option < Struct[untyped]
  def name: -> String
  def name=: (String name) -> String
  def value: -> Integer
  def value=: (Integer value) -> Integer
  def initialize: (?name: String, ?value: Integer) -> void
  def self.members: -> Array[:name | :value]
end
```

## Splat member list

```yaml
known_issue: true
```

### update

```ruby
MEMBERS = %i[name count]

Entry = Struct.new(*MEMBERS, keyword_init: true)

def entry_name = Entry.new(name: "a", count: 1).name
def entry_count = Entry.new(name: "a", count: 1).count
```

### result

```rbs
MEMBERS: [:name, :count]

class Entry < Struct[untyped]
  def name: -> String
  def name=: (String name) -> String
  def count: -> Integer
  def count=: (Integer count) -> Integer
  def initialize: (?name: String, ?count: Integer) -> void
  def self.members: -> Array[:count | :name]
end

class Object < BasicObject
  def entry_name: -> String
  def entry_count: -> Integer
end
```

## Register block def on generated class

```yaml
known_issue: true
```

### update

```ruby
Item = Struct.new(:name, :count) do
  def label = "item"

  def reset_value = reset_count

  private

  def reset_count = 0
end

def read_label = Item.new("a", 1).label
def read_reset = Item.new("b", 2).reset_value
```

### result

```rbs
class Item < Struct[untyped]
  def name: -> String
  def name=: (String name) -> String
  def count: -> Integer
  def count=: (Integer count) -> Integer
  def initialize: (?String name, ?Integer count) -> void
  def self.members: -> Array[:count | :name]
  def label: -> "item"
  def reset_value: -> 0
  private def reset_count: -> 0
end

class Object < BasicObject
  def read_label: -> "item"
  def read_reset: -> 0
end
```

## Single member

```yaml
known_issue: true
```

### update

```ruby
Wrapper = Struct.new(:value)
```

### result

```rbs
class Wrapper < Struct[untyped]
  def value: -> untyped
  def value=: (untyped value) -> untyped
  def initialize: (?untyped value) -> void
  def self.members: -> Array[:value]
end
```

## const_set pattern

```yaml
known_issue: true
```

### update

```ruby
module Store
  const_set(:Pair, Struct.new(:key, :value, keyword_init: true))
end

def pair_key = Store::Pair.new(key: :name, value: 1).key
def pair_value = Store::Pair.new(key: :name, value: 1).value
```

### result

```rbs
class Object < BasicObject
  def pair_key: -> Symbol
  def pair_value: -> Integer
end

module Store
end

class Store::Pair < Struct[untyped]
  def key: -> Symbol
  def key=: (Symbol key) -> Symbol
  def value: -> Integer
  def value=: (Integer value) -> Integer
  def initialize: (?key: Symbol, ?value: Integer) -> void
  def self.members: -> Array[:key | :value]
end
```

## Struct.new superclass members from the call site

```yaml
known_issue: true
```

### update

```ruby
class Point < Struct.new(:x, :y)
end

def foo = Point.new(1, "hello").x
```

### result

```rbs
class Object < BasicObject
  def foo: -> Integer
end

class Point < Struct[untyped]
  def x: -> Integer
  def x=: (Integer x) -> Integer
  def y: -> String
  def y=: (String y) -> String
  def initialize: (?Integer x, ?String y) -> void
  def self.members: -> Array[:x | :y]
end
```

## Struct bracket constructor returns the struct and types its members

```yaml
known_issue: true
```

### update

```ruby
Pair = Struct.new(:left, :right)

class Builder
  def build = Pair[1, 2]
end
```

### result

```rbs
class Builder
  def build: -> Pair
end

class Pair < Struct[untyped]
  def left: -> Integer
  def left=: (Integer left) -> Integer
  def right: -> Integer
  def right=: (Integer right) -> Integer
  def initialize: (?Integer left, ?Integer right) -> void
  def self.members: -> Array[:left | :right]
end
```

## Struct member names ending with a question mark

```yaml
known_issue: true
```

### update

```ruby
Pair = Struct.new(:quoted?, :name)
```

### result

```rbs
class Pair < Struct[untyped]
  def quoted?: -> untyped
  def `quoted?=`: (untyped) -> untyped
  def name: -> untyped
  def name=: (untyped name) -> untyped
  def initialize: (?untyped, ?untyped name) -> void
  def self.members: -> Array[:name | :quoted?]
end
```

## Struct new assigned with or-assign is a class

```yaml
known_issue: true
```

### update

```ruby
module Mu
  Operator ||= Struct.new(:separator, :prefix)
  def self.op = Operator.new(",", false)
end
```

### result

```rbs
module Mu
  def self.op: -> Mu::Operator
end

class Mu::Operator < Struct[untyped]
  def separator: -> String
  def separator=: (String separator) -> String
  def prefix: -> bool
  def prefix=: (bool prefix) -> bool
  def initialize: (?String separator, ?bool prefix) -> void
  def self.members: -> Array[:prefix | :separator]
end
```
