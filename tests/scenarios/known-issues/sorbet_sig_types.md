# Known Issues / Sorbet Sig Types

## T.proc.bind becomes the block self type

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { params(blk: T.proc.bind(String).returns(Integer)).void }
  def d(&blk); end
end
```

### result

```rbs
class A
  extend T::Sig

  def d: { () [self: String] -> Integer } -> void
end
```

## T.proc.bind in a proc param becomes the proc self type

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { params(h: T.proc.bind(A).params(s: String).returns(Integer)).void }
  def a(h); end
end
```

### result

```rbs
class A
  extend T::Sig

  def a: ((^(String) [self: A] -> Integer) h) -> void
end
```

## Sorbet type alias is expanded in sigs

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  Num = T.type_alias { T.any(Integer, Float) }
  sig { params(x: Num).returns(Num) }
  def a(x) = x
end
class Use
  def c = A.new.a(1)
end
```

### result

```rbs
class A
  extend T::Sig

  def a: ((Integer | Float) x) -> (Integer | Float)
end

class Use
  def c: -> (Integer | Float)
end
```

## Old style Sorbet type alias is expanded in sigs

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  OldStyle = T.type_alias(T.any(Integer, String))
  sig { returns(OldStyle) }
  def b = 1
end
```

### result

```rbs
class A
  extend T::Sig

  def b: -> (Integer | String)
end
```

## Sorbet type alias in an ivar T.let is expanded

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  Num = T.type_alias { T.any(Integer, Float) }
  def initialize
    @n = T.let(1, Num)
  end
  def n = @n
end
```

### result

```rbs
class A
  def initialize: -> void
  def n: -> (Integer | Float)
end
```

## TrueClass and FalseClass are not bool

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(TrueClass) }
  def d = true
  sig { returns(FalseClass) }
  def f = false
end
```

### result

```rbs
class A
  extend T::Sig

  def d: -> true
  def f: -> false
end
```

## T::Enumerator::Chain drops the T:: prefix

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(T::Enumerator::Chain[Integer]) }
  def j = T.unsafe(nil)
end
```

### result

```rbs
class A
  extend T::Sig

  def j: -> Enumerator::Chain[Integer]
end
```

## T.attached_class becomes instance

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(T.attached_class) }
  def self.make = new
  sig { returns(T::Array[T.attached_class]) }
  def self.all = []
  sig { returns(T.nilable(T.attached_class)) }
  def self.find = nil
end
```

### result

```rbs
class A
  extend T::Sig

  def self.make: -> instance
  def self.all: -> Array[instance]
  def self.find: -> instance?
end
```

## T.bind in a block types the block value

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(Integer) }
  def size = 1
end
class Use
  def blk_ret
    [1].map do
      T.bind(self, A)
      size
    end
  end
end
```

### result

```rbs
class A
  extend T::Sig

  def size: -> Integer
end

class Use
  def blk_ret: -> Array[Integer]
end
```

## T.bind in a lambda types the lambda value

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { returns(String) }
  def nm = "x"
end
class Use
  def b = -> { T.bind(self, A); nm }.call
end
```

### result

```rbs
class A
  extend T::Sig

  def nm: -> String
end

class Use
  def b: -> String
end
```

## T.reveal_type returns its argument

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def j = T.reveal_type(1)
end
```

### result

```rbs
class A
  def j: -> 1
end
```
