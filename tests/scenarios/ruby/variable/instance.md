# Ruby / Variable / Instance

## Unresolved ivar returns untyped

### update

```ruby
class A
  def missing = @missing
end
```

### result

```rbs
class A
  def missing: -> untyped
end
```

## Instance variable set in initialize

### update

```ruby
class A
  def initialize
    @x = "a"
  end
  def foo = @x
end
```

### result

```rbs
class A
  def initialize: -> void
  def foo: -> "a"
end
```

## Multiple instance variables

### update

```ruby
class A
  def initialize
    @x = "a"
    @y = 30
  end
  def foo = @x
  def bar = @y
end
```

### result

```rbs
class A
  def initialize: -> void
  def foo: -> "a"
  def bar: -> 30
end
```

## Assign instance variable in method

### update

```ruby
class A
  def initialize
    @x = 0
  end
  def foo
    @x = 1
    @x
  end
end
```

### result

```rbs
class A
  def initialize: -> void
  def foo: -> 1
end
```

## Instance variables from initialize with multiple args

### update

```ruby
class A
  def initialize(x, y, z)
    @x = x
    @y = y
    @z = z
  end
end

A.new(1, 1.0, "a")
```

### result

```rbs
class A
  def initialize: (Integer x, Float y, String z) -> void
end
```

## Set in initialize and return in method

### update

```ruby
class A
  def initialize(n)
    @n = n
  end

  def value = @n
end

A.new(42)
```

### result

```rbs
class A
  def initialize: (Integer n) -> void
  def value: -> Integer
end
```

## Annotated initialize parameter types its ivar

### update

```ruby
class User
  #: (String) -> void
  def initialize(name)
    @name = name
  end

  def name = @name
end
```

### result

```rbs
class User
  def initialize: (String name) -> void
  def name: -> String
end
```

## Assign literal in initialize and return in method

### update

```ruby
class A
  def initialize(x)
    @x = 42
  end

  def foo = @x
end
```

### result

```rbs
class A
  def initialize: (untyped x) -> void
  def foo: -> 42
end
```

## Reuse ivar inside same `def self.x`

### update

```ruby
module M
  def self.count
    @count ||= 4
    @count + 1
  end

  def self.cached
    @cached ||= "hello"
    @cached.length
  end
end
```

### result

```rbs
module M
  def self.count: -> Integer
  def self.cached: -> 5
end
```

## `instance_variable_get` with static ivar name

### update

```ruby
class A
  def initialize(name, count)
    @name = name
    @count = count
  end

  def name_value = instance_variable_get(:@name)
  def count_value = instance_variable_get("@count")
  def missing_value = instance_variable_get(:@missing)
end

A.new("item", 1)
```

### result

```rbs
class A
  def initialize: (String name, Integer count) -> void
  def name_value: -> String
  def count_value: -> Integer
  def missing_value: -> untyped
end
```

## Instance variable reflection with interpolated name

### update

```ruby
class A
  def read_name
    @name = "item"
    key = "name"
    instance_variable_get("@#{key}")
  end

  def set_count
    key = "count"
    instance_variable_set(:"@#{key}", 1)
    @count
  end

  def read_union(flag)
    @name = "item"
    @count = 1
    key = flag ? "name" : "count"
    instance_variable_get("@#{key}")
  end

  def present
    key = "name"
    instance_variable_defined?("@#{key}")
  end
end
```

### result

```rbs
class A
  def read_name: -> "item"
  def set_count: -> 1
  def read_union: (untyped flag) -> (1 | "item")
  def present: -> bool
end
```

## `instance_variable_set` affects return and later ivar read

### update

```ruby
class A
  def set_name
    instance_variable_set(:@name, "item")
  end

  def set_count
    instance_variable_set("@count", 1)
    @count
  end

  def set_via_send
    public_send(:instance_variable_set, :@flag, true)
    send(:instance_variable_get, :@flag)
  end
end
```

### result

```rbs
class A
  def set_name: -> "item"
  def set_count: -> 1
  def set_via_send: -> true
end
```

## `instance_variable_get` on explicit receiver reads known ivar

### update

```ruby
class Item
  def initialize(name)
    @name = name
  end
end

class Box
  def initialize(item)
    @item = item
  end

  def item_name
    @item.instance_variable_get(:@name)
  end

  def class_value
    Item.instance_variable_set(:@kind, :entry)
    Item.instance_variable_get(:@kind)
  end
end

Box.new(Item.new("item"))
```

### result

```rbs
class Box
  def initialize: (Item item) -> void
  def item_name: -> String
  def class_value: -> :entry
end

class Item
  def initialize: (String name) -> void
end
```

## `instance_variable_get` accepts static to_sym names

### update

```ruby
class Item
  def initialize
    @name = "item"
    @count = 1
  end

  def read_name
    field = "name"
    instance_variable_get("@#{field}".to_sym)
  end

  def read_union(flag)
    field = flag ? "name" : "count"
    instance_variable_get("@#{field}".intern)
  end
end
```

### result

```rbs
class Item
  def initialize: -> void
  def read_name: -> "item"
  def read_union: (untyped flag) -> (1 | "item")
end
```

## Subclass method reads instance variable from superclass initialize

### update

```ruby
class Base
  def initialize(x)
    @x = "42"
  end

  def from_base(_)
    @x
  end
end

class Sub < Base
  def from_sub(_)
    @x
  end
end
```

### result

```rbs
class Base
  def initialize: (untyped x) -> void
  def from_base: (untyped _) -> "42"
end

class Sub < Base
  def from_sub: (untyped _) -> "42"
end
```

## Read-before-write ivar is treated as a falsey guard

### update

```ruby
class Sentinel
  def update
    return "skip" if @warning_issued
    @warning_issued = true
    "first call"
  end
end
```

### result

```rbs
class Sentinel
  def update: -> ("first call" | "skip")
end
```

## Class instance variable guard narrows a cached return

### update

```ruby
class LazyClassCache
  def self.reset
    @value = nil
  end

  def self.value
    return @value if @value
    @value ||= "cached"
  end
end
```

### result

```rbs
class LazyClassCache
  def self.reset: -> nil
  def self.value: -> "cached"
end
```

## Self-referential lvar nil check is true

### update

```ruby
def foo
  x = x.nil?
  x
end
```

### result

```rbs
class Object < BasicObject
  def foo: -> true
end
```

## Dynamic ivar names preserve name-value correlation

### update

```ruby
class ReflectedAttributes
  def initialize(flag)
    @items = []
    @name = "item"

    ivar = flag ? :@items : :@name
    value = flag ? [] : "item"
    instance_variable_set(ivar, value)
  end

  def items = @items
  def name = @name
end
```

### result

```rbs
class ReflectedAttributes
  def initialize: (untyped flag) -> void
  def items: -> [ ]
  def name: -> "item"
end
```

## Singleton and instance variables keep separate types

### update

```ruby
class SeparateIvarScopes
  @value = "class"

  def initialize
    @value = nil
  end

  def self.singleton_value = @value
  def instance_value = @value
end
```

### result

```rbs
class SeparateIvarScopes
  def initialize: -> void
  def self.singleton_value: -> "class"
  def instance_value: -> nil
end
```

## A duplicated singleton ivar stays concrete within its method

### update

```ruby
class SingletonConfigFlow
  @defaults = Hash.new
  @config = nil

  def self.load
    @config = @defaults.dup
    @config.merge!({})
  end
end
```

### result

```rbs
class SingletonConfigFlow
  def self.load: -> Hash[untyped, untyped]
end
```

## Ivar from initialize passed to a helper types the helper parameter

### update

```ruby
class Holder
  def initialize(value)
    @value = value
  end

  def run = take(@value)
  def take(v) = v + 1
end

Holder.new(1)
```

### result

```rbs
class Holder
  def initialize: (Integer value) -> void
  def run: -> Integer
  def take: (Integer v) -> Integer
end
```

## Superclass reader sees instance variable writes from a subclass

### update

```ruby
class Base
  def value = @value
  def assign = (@value = :base)
end

class Child < Base
  def assign = (@value = :child)
end
```

### result

```rbs
class Base
  def value: -> (:base | :child)
  def assign: -> :base
end

class Child < Base
  def assign: -> :child
end
```

## A chained local and ivar write records the ivar type

### update

```ruby
class Buffered
  def body
    return @buffered if defined?(@buffered)
    buffer = @buffered = String.new
    buffer
  end

  def peek = @buffered
end
```

### result

```rbs
class Buffered
  def body: -> String
  def peek: -> String
end
```

## An ivar set from a parameter with an or fallback keeps the joined type

### update

```ruby
class OrFallback
  def initialize(label)
    @label = label || "none"
  end

  def label = @label
end

OrFallback.new(nil)
OrFallback.new("a")
```

### result

```rbs
class OrFallback
  def initialize: (String? label) -> void
  def label: -> String
end
```

## A multiple assignment qualifies a constant defined later in the class

### update

```ruby
module Outer
  class Apu
    def initialize
      @p0, @p1 = Pulse.new(self), Pulse.new(self)
      @single = Pulse.new(self)
      @mixer = Mixer.new(@p0, @single)
    end

    def p0 = @p0

    class Pulse
      def initialize(x) = @x = x
    end

    class Mixer
      def initialize(a, b)
        @a = a
        @b = b
      end
    end
  end
end
```

### result

```rbs
module Outer
end

class Outer::Apu
  def initialize: -> void
  def p0: -> Outer::Apu::Pulse
end

class Outer::Apu::Mixer
  def initialize: (Outer::Apu::Pulse a, Outer::Apu::Pulse b) -> void
end

class Outer::Apu::Pulse
  def initialize: (Outer::Apu x) -> void
end
```

## A class read before its definition keeps its full name in its own instance variable

### update

```ruby
class AST
  def self.create(raw) = SigFuncType.new(raw)

  class SigFuncType
    attr_reader :blk

    def initialize(raw) = @blk = raw ? AST.create(nil) : nil
  end
end
```

### result

```rbs
class AST
  def self.create: (nil raw) -> AST::SigFuncType
end

class AST::SigFuncType
  def blk: -> AST::SigFuncType?
  def initialize: (nil raw) -> void
end
```

## An ivar read of a class defined later in the class body names the nested class

### update

```ruby
module Outer
  class Holder
    def initialize
      @part = Part.new
    end

    def part = @part

    class Part
    end
  end
end
```

### result

```rbs
module Outer
end

class Outer::Holder
  def initialize: -> void
  def part: -> Outer::Holder::Part
end

class Outer::Holder::Part
end
```

## An ivar set from a nil default parameter keeps nil

### update

```ruby
class NilDefault
  def initialize(value = nil)
    @value = value
  end

  def value = @value
end

NilDefault.new
NilDefault.new("a")
```

### result

```rbs
class NilDefault
  def initialize: (?String? value) -> void
  def value: -> String?
end
```

## An ivar set from a default parameter that every caller passes keeps the argument type

### update

```ruby
class PassedDefault
  def initialize(value = nil)
    @value = value
  end

  def value = @value
end

PassedDefault.new("a")
```

### result

```rbs
class PassedDefault
  def initialize: (?String? value) -> void
  def value: -> String
end
```

## An in-place change outside initialize does not read initialize arguments

### update

```ruby
class SpecList
  def initialize(development = false)
    @specs = []
    @development = development
  end

  def add(*specs) = @specs.concat(specs)

  def specs = @specs
end

SpecList.new
```

### result

```rbs
class SpecList
  def initialize: (?bool development) -> void
  def add: (*untyped specs) -> Array[untyped]
  def specs: -> Array[untyped]
end
```

## A value read back from the same parameter adds nothing to it

### update

```ruby
class FileCtx; end

class LocalEnv
  def initialize(file_context)
    @file_context = file_context
  end

  attr_reader :file_context
end

class Node
  def initialize(lenv)
    @lenv = lenv
  end

  def child = LocalEnv.new(@lenv.file_context)
end

Node.new(LocalEnv.new(FileCtx.new))
```

### result

```rbs
class FileCtx
end

class LocalEnv
  def initialize: (FileCtx file_context) -> void
  def file_context: -> FileCtx
end

class Node
  def initialize: (LocalEnv lenv) -> void
  def child: -> LocalEnv
end
```

## Guard on an ivar set from a constructor argument keeps the argument type

### update

```ruby
class Bar
  def qux = 42
end

class Foo
  def initialize(bar)
    @bar = bar
  end

  def direct = @bar.qux
  def guarded = @bar ? @bar.qux : nil

  def early_return
    return unless @bar
    @bar.qux
  end
end

Foo.new(Bar.new)
```

### result

```rbs
class Bar
  def qux: -> 42
end

class Foo
  def initialize: (Bar bar) -> void
  def direct: -> 42
  def guarded: -> 42?
  def early_return: -> 42?
end
```

## Guard on an ivar set from a constructor argument does not bind another method's parameter

### update

```ruby
class Installer
  def initialize(options)
    @format = options[:format]
  end

  def name_for(filename)
    if @format
      "formatted"
    else
      filename
    end
  end
end
```

### result

```rbs
class Installer
  def initialize: (untyped options) -> void
  def name_for: [F] (F filename) -> ("formatted" | F)
end
```

## Guard on an attribute reader set from a constructor argument keeps the argument type

### update

```ruby
class Link
  attr_reader :succ

  def initialize(succ)
    @succ = succ
  end

  def size = 3
  def succ_size = succ ? succ.size : 0
end

Link.new(Link.new(nil))
```

### result

```rbs
class Link
  def succ: -> Link?
  def initialize: (Link? succ) -> void
  def size: -> 3
  def succ_size: -> (0 | 3)
end
```
