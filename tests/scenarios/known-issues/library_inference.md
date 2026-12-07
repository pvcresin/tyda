# Known Issues / Library Inference

## Singleton new declared in RBS overrides the constructor

```rbs
module Fx
  def self.new: () -> Fx::Conn
  class Conn
  end
end
class Kx
  def self.new: () -> String
end
```

### update

```ruby
class A
  def c = Fx.new
  def k = Kx.new
end
```

### result

```rbs
class A
  def c: -> Fx::Conn
  def k: -> String
end
```

## module_function makes a singleton and a private instance method

### update

```ruby
module Mf
  def make = 1
  module_function :make
end
```

### result

```rbs
module Mf
  def self?.make: -> 1
end
```

## Memoized array keeps elements pushed by other methods

### update

```ruby
class T
  def store = @store ||= []
  def add(v) = store << v
  def add_s = add("s")
end
class U
  def initialize = @items = []
  def items = @items
end
class V
  def fill(u) = u.items << 1
end
V.new.fill(U.new)
```

### result

```rbs
class T
  def store: -> Array[String]
  def add: (String v) -> Array[String]
  def add_s: -> Array[String]
end

class U
  def initialize: -> void
  def items: -> Array[Integer]
end

class V
  def fill: (U u) -> Array[Integer]
end
```

## super under an unknown superclass does not use Kernel methods

### update

```ruby
class Info < Ext::Mash
  def select = super
  def format = super
end
```

### result

```rbs
class Info < Ext::Mash
  def select: -> untyped
  def format: -> untyped
end
```

## Hash merged with an untyped hash keeps its keys

### update

```ruby
class Cl
  attr_reader :options
  def initialize(opts = {})
    @options = { url: "x", connection_opts: {} }.merge(opts)
    @options[:connection_opts][:ssl] = 1
  end
  def m(opts) = { url: "x" }.merge(opts)
end
```

### result

```rbs
class Cl
  def options: -> Hash[untyped, untyped]
  def initialize: (?Hash[untyped, untyped] opts) -> void
  def m: (untyped opts) -> Hash[untyped, untyped]
end
```

## A hash with unknown keys merged with a literal keeps the unknown keys

### update

```ruby
class Headers
  # @rbs () -> Hash[untyped, untyped]
  def raw = {}

  def masked = raw.merge("k" => "x")
end
```

### result

```rbs
class Headers
  def raw: -> Hash[untyped, untyped]
  def masked: -> Hash[untyped, untyped]
end
```

## Splat of a union of arrays spreads the elements

### update

```ruby
class Sp
  def d(c)
    items = c ? [1].map { _1 } : ["s"].map { _1 }
    [0, *items]
  end
end
```

### result

```rbs
class Sp
  def d: (untyped c) -> Array[0 | 1 | "s"]
end
```

## Values of a hash with a default block keep elements pushed later

### update

```ruby
class Rule
end

class Validator
  def self.rules
    @rules ||= Hash.new { |h, k| h[k] = [] }
  end

  def self.rule(keys)
    keys.each { |k| rules[k] << Rule.new }
  end

  def self.validate!(key)
    rules[key].each { |rule| rule }
  end
end

Validator.rule(%w[a b])
```

### result

```rbs
class Rule
end

class Validator
  def self.rules: -> Hash[untyped, Array[Rule]]
  def self.rule: (Array[String] keys) -> Array[String]
  def self.validate!: (untyped key) -> Array[Rule]
end
```

## Arithmetic on a Float or Integer receiver does not pick the Complex overload

### update

```ruby
class A
  def hours = rand > 0.5 ? 1.5 : nil
  def a = (hours || 0) * 3 / 100
end
```

### result

```rbs
class A
  def hours: -> Float?
  def a: -> (Float | Integer)
end
```

## Rational times an Integer is Rational

### update

```ruby
class A
  def a = Rational(1, 2) * 2
end
```

### result

```rbs
class A
  def a: -> Rational
end
```

## An unknown argument does not pick an overload of an instance variable receiver

### update

```ruby
require "date"

class Calendar
  def initialize
    @to = Date.civil(2020, 2, 1)
  end

  def gap(from) = @to - from
end
```

### result

```rbs
class Calendar
  def initialize: -> void
  def gap: (untyped from) -> untyped
end
```

## zip with an array argument returns pairs

### update

```ruby
class Pairs
  def pairs(left, right)
    return unless left.is_a?(Array) && right.is_a?(Array)

    left.zip(right)
  end
end
```

### result

```rbs
class Pairs
  def pairs: (untyped left, untyped right) -> Array[[untyped, untyped]]?
end
```

## A module method reads the including class through self.class

### update

```ruby
module Scoped
  def klass = self.class
  def scope_name = scope_base.to_s
end

module Named
  private

  def scope_base = :item
end

class Item
  include Scoped
  include Named

  def k = klass
  def n = scope_name
end
```

### result

```rbs
class Item
  include Scoped
  include Named

  def k: -> singleton(Item)
  def n: -> String
end

module Named
  private def scope_base: -> :item
end

module Scoped
  def klass: -> singleton(Scoped)
  def scope_name: -> String
end
```

## A call in a module reaches a method that uses self.class in another module

### update

```ruby
module Scoped
  def scope_all = scope_base
end

module Ordered
  private

  def scope_base = self.class.order(:lft)
end

class Row
  include Scoped
  include Ordered

  def self.order(key) = [key]

  def a = scope_all
  def b = scope_base
end
```

### result

```rbs
module Ordered
  private def scope_base: -> untyped
end

class Row
  include Scoped
  include Ordered

  def self.order: [K] (K key) -> [K]
  def a: -> Array[Symbol]
  def b: -> Array[Symbol]
end

module Scoped
  def scope_all: -> untyped
end
```
