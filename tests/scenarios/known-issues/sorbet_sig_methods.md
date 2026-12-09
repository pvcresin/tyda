# Known Issues / Sorbet Sig Methods

## sig(:final) applies the signature

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig(:final) { returns(Integer) }
  def c = 1
end
```

### result

```rbs
class A
  extend T::Sig

  def c: -> Integer
end
```

## T::Sig::WithoutRuntime.sig applies the signature

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  T::Sig::WithoutRuntime.sig { returns(Integer) }
  def a = 1
end
```

### result

```rbs
class A
  def a: -> Integer
end
```

## sig on attr_reader gives the reader type

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(Integer) }
  attr_reader :count
  def initialize
    @count = 0
  end
end
```

### result

```rbs
class A
  extend T::Sig

  def count: -> Integer
  def initialize: -> void
end
```

## sig on attr_writer gives the writer type

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { params(name: String).returns(String) }
  attr_writer :name
end
```

### result

```rbs
class A
  extend T::Sig

  def name=: (String name) -> String
end
```

## sig on attr_accessor gives the reader and writer types

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(T.nilable(String)) }
  attr_accessor :label
  def initialize
    @label = nil
  end
end
```

### result

```rbs
class A
  extend T::Sig

  def label: -> String?
  def label=: (String? label) -> String?
  def initialize: -> void
end
```

## One sig on attr_accessor with several names types all of them

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(Integer) }
  attr_accessor :x, :y
end
```

### result

```rbs
class A
  extend T::Sig

  def x: -> Integer
  def x=: (Integer x) -> Integer
  def y: -> Integer
  def y=: (Integer y) -> Integer
end
```

## Nilable sig on attr_accessor declares the instance variable

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(T.nilable(Integer)) }
  attr_accessor :foo
  def peek = @foo
end
```

### result

```rbs
class A
  extend T::Sig

  def foo: -> Integer?
  def foo=: (Integer? foo) -> Integer?
  def peek: -> Integer?
end
```

## Rest, keyword rest, and block params stored in ivars keep their sig types

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { params(args: Integer, opts: String, blk: T.proc.returns(Integer)).void }
  def initialize(*args, **opts, &blk)
    @a = args
    @o = opts
    @b = blk
  end
  def a2 = @a
  def o2 = @o
  def b2 = @b
end
```

### result

```rbs
class A
  extend T::Sig

  def initialize: (*Integer args, **String opts) { () -> Integer } -> void
  def a2: -> Array[Integer]
  def o2: -> Hash[Symbol, String]
  def b2: -> (^() -> Integer)
end
```

## Memoized T.let with or-assign declares the ivar

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(T::Array[Integer]) }
  def items
    @items ||= T.let([], T.nilable(T::Array[Integer]))
  end
  def peek = @items
end
```

### result

```rbs
class A
  extend T::Sig

  def items: -> Array[Integer]
  def peek: -> Array[Integer]?
end
```

## Ivars written in a Sorbet sig initialize keep their types

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig

  sig { void }
  def initialize
    @x = T.let(42, Integer)
  end

  def gx = @x
end
```

### result

```rbs
class A
  extend T::Sig

  def initialize: -> void
  def gx: -> Integer
end
```
