# Known Issues / Declared Type Widening

## An annotated ivar is not widened by arguments pushed from callers

### update

```ruby
class Foo
  #: String
  attr_accessor :bar

  def initialize bar
    @bar = bar
    @list = [] #: Array[Integer]
  end

  def add thing
    @list << thing
  end
end

foo = Foo.new("hello")
foo.add 123
foo.add "hi"
```

### result

```rbs
class Foo
  def bar: -> String
  def bar=: (String bar) -> String
  def initialize: (String bar) -> void
  def add: ((Integer | String) thing) -> Array[Integer]
end
```

## An annotated ivar is not widened by an untyped pushed parameter

### update

```ruby
class Foo
  def initialize
    @list = [] #: Array[Integer]
  end

  def add(thing) = @list << thing
end
```

### result

```rbs
class Foo
  def initialize: -> void
  def add: (untyped thing) -> Array[Integer]
end
```

## An annotated ivar is not widened by a pushed literal

### update

```ruby
class Foo
  def initialize
    @list = [] #: Array[Integer]
  end

  def add = @list << "s"
  def get = @list
end
```

### result

```rbs
class Foo
  def initialize: -> void
  def add: -> Array[Integer]
  def get: -> Array[Integer]
end
```

## An annotated ivar is not widened by reassignment

### update

```ruby
class Foo
  def initialize
    @x = 1 #: Integer
  end

  def set = @x = "s"
  def get = @x
end
```

### result

```rbs
class Foo
  def initialize: -> void
  def set: -> "s"
  def get: -> Integer
end
```

## An annotated ivar does not become untyped by reassignment from a caller

### update

```ruby
class Foo
  def initialize
    @n = 0 #: Integer
  end

  def set(v) = @n = v
  def n = @n
end

Foo.new.set("x")
```

### result

```rbs
class Foo
  def initialize: -> void
  def set: (String v) -> String
  def n: -> Integer
end
```

## An annotated hash ivar keeps its value type after a store

### update

```ruby
class Foo
  def initialize
    @h = {} #: Hash[Symbol, Integer]
  end

  def get = @h
  def put(k, v) = @h[k] = v
end

Foo.new.put(:a, "s")
```

### result

```rbs
class Foo
  def initialize: -> void
  def get: -> Hash[Symbol, Integer]
  def put: (Symbol k, String v) -> String
end
```

## An annotated nested hash ivar keeps its key and value types

### update

```ruby
class Foo
  def initialize
    @h = {} #: Hash[String, Array[Integer]]
  end

  def h = @h
  def add(k) = (@h[k] ||= []) << "x"
end
```

### result

```rbs
class Foo
  def initialize: -> void
  def h: -> Hash[String, Array[Integer]]
  def add: (untyped k) -> Array[Integer]
end
```

## An annotated ivar is not widened by plus-assign

### update

```ruby
class Foo
  def initialize
    @list = [] #: Array[Integer]
  end

  def add = @list += ["s"]
  def get = @list
end
```

### result

```rbs
class Foo
  def initialize: -> void
  def add: -> Array[Integer]
  def get: -> Array[Integer]
end
```

## An annotated ivar is not widened by a push in a block

### update

```ruby
class Foo
  def initialize
    @list = [] #: Array[Integer]
  end

  def fill(xs) = xs.each { |x| @list << x }
  def get = @list
end

Foo.new.fill(["s"])
```

### result

```rbs
class Foo
  def initialize: -> void
  def fill: (Array[String] xs) -> Array[String]
  def get: -> Array[Integer]
end
```

## concat on an annotated ivar returns the declared type

### update

```ruby
class Foo
  def initialize
    @list = [] #: Array[Integer]
  end

  def more(xs) = @list.concat(xs)
  def get = @list
end

Foo.new.more(["s"])
```

### result

```rbs
class Foo
  def initialize: -> void
  def more: (Array[String] xs) -> Array[Integer]
  def get: -> Array[Integer]
end
```

## An annotated local is not widened by reassignment

### update

```ruby
class A
  def reassign
    x = 1 #: Integer
    x = "s"
    x
  end
end
```

### result

```rbs
class A
  def reassign: -> Integer
end
```

## An annotated local is not widened by a push

### update

```ruby
class A
  def push
    x = [] #: Array[Integer]
    x << "s"
    x
  end
end
```

### result

```rbs
class A
  def push: -> Array[Integer]
end
```

## An annotated local hash is not widened by a store

### update

```ruby
class A
  def store
    h = {} #: Hash[Symbol, Integer]
    h[:a] = "s"
    h
  end
end
```

### result

```rbs
class A
  def store: -> Hash[Symbol, Integer]
end
```

## An annotated local is not widened by plus-assign

### update

```ruby
class A
  def add
    x = [] #: Array[Integer]
    x += ["s"]
    x
  end
end
```

### result

```rbs
class A
  def add: -> Array[Integer]
end
```

## An annotated constant is not widened by a pushed argument

### update

```ruby
class K
  LIST = [] #: Array[String]
  def self.add(s) = LIST << s
end

K.add(1)
```

### result

```rbs
class K
  LIST: Array[String]

  def self.add: (Integer s) -> Array[String]
end
```

## An annotated constant is not widened by a pushed literal

### update

```ruby
class K
  LIST = [] #: Array[String]
  def self.add = LIST << 1
end
```

### result

```rbs
class K
  LIST: Array[String]

  def self.add: -> Array[String]
end
```

## An annotated global is not widened by a push

### update

```ruby
class A
  def self.init = $list = [] #: Array[Integer]
  def self.add = $list << "s"
end
```

### result

```rbs
class A
  def self.init: -> Array[Integer]
  def self.add: -> Array[Integer]
end
```

## An ivar typed by an attribute is not widened by a pushed argument

### update

```ruby
class A
  #: Array[Integer]
  attr_reader :list

  def initialize
    @list = []
  end

  def add(x) = @list << x
end

A.new.add("s")
```

### result

```rbs
class A
  def list: -> Array[Integer]
  def initialize: -> void
  def add: (String x) -> Array[Integer]
end
```

## An ivar typed by an attribute is not widened by reassignment

### update

```ruby
class A
  #: Integer
  attr_accessor :a

  def initialize
    @a = 1
  end

  def set = @a = "s"
  def get = @a
end
```

### result

```rbs
class A
  def a: -> Integer
  def a=: (Integer a) -> Integer
  def initialize: -> void
  def set: -> "s"
  def get: -> Integer
end
```

## An @rbs ivar declaration is not widened by a push

### update

```ruby
class Box
  # @rbs @items: Array[Integer]

  def initialize
    @items = []
  end

  def items = @items
  def add = @items << "s"
end
```

### result

```rbs
class Box
  @items: Array[Integer]

  def initialize: -> void
  def items: -> Array[Integer]
  def add: -> Array[Integer]
end
```

## A T.let ivar is not widened by arguments pushed from callers

### update

`sorbet/config`

```ruby
.
```

```ruby
class Bag
  def initialize
    @list = T.let([], T::Array[Integer])
  end

  def add(thing) = @list << thing
  def get = @list
end

Bag.new.add(123)
Bag.new.add("hi")
```

### result

```rbs
class Bag
  def initialize: -> void
  def add: ((Integer | String) thing) -> Array[Integer]
  def get: -> Array[Integer]
end
```

## A memoized T.let ivar is not widened by a push through its reader

### update

`sorbet/config`

```ruby
.
```

```ruby
class Bag
  def items
    @items = T.let(@items, T.nilable(T::Array[Integer]))
    @items ||= []
  end

  def add = items << "x"
end
```

### result

```rbs
class Bag
  def items: -> Array[Integer]
  def add: -> Array[Integer]
end
```

## A T.let hash with a default block keeps its types after a push

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def initialize
    @h = T.let(Hash.new { |h, k| h[k] = [] }, T::Hash[String, T::Array[Integer]])
  end

  def h = @h
  def add(k) = @h[k] << "x"
end
```

### result

```rbs
class A
  def initialize: -> void
  def h: -> Hash[String, Array[Integer]]
  def add: (untyped k) -> Array[Integer]
end
```

## A T.let nilable ivar is not widened by reassignment

### update

`sorbet/config`

```ruby
.
```

```ruby
class Cache
  def initialize
    @v = T.let(nil, T.nilable(String))
  end

  def set = @v = 1
  def get = @v
end
```

### result

```rbs
class Cache
  def initialize: -> void
  def set: -> 1
  def get: -> String?
end
```

## A T.let class variable is not widened by a push

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  @@list = T.let([], T::Array[Integer])
  def self.add = @@list << "s"
  def self.list = @@list
end
```

### result

```rbs
class A
  def self.add: -> Array[Integer]
  def self.list: -> Array[Integer]
end
```

## A T.let local is not widened by a push

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def run
    xs = T.let([], T::Array[Integer])
    xs << "s"
    xs
  end
end
```

### result

```rbs
class A
  def run: -> Array[Integer]
end
```

## A T.let local is not widened by a push in a block

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def a
    acc = T.let([], T::Array[String])
    [1, 2].each { |i| acc << i }
    acc
  end
end
```

### result

```rbs
class A
  def a: -> Array[String]
end
```

## A T.let local hash is not widened by a store in a block

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def a
    h = T.let({}, T::Hash[Symbol, Integer])
    [1].each { |i| h[:a] = "x" }
    h
  end
end
```

### result

```rbs
class A
  def a: -> Hash[Symbol, Integer]
end
```

## A T.let local is not widened by reassignment in a block

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def a(list)
    result = T.let(nil, T.nilable(String))
    list.each { |x| result = x }
    result
  end
end

A.new.a([1])
```

### result

```rbs
class A
  def a: (Array[Integer] list) -> String?
end
```
