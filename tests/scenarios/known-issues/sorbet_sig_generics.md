# Known Issues / Sorbet Generics

## Fixed type_member in a subclass binds the superclass type argument

### update

`sorbet/config`

```ruby
.
```

```ruby
class Box
  extend T::Sig
  extend T::Generic
  Elem = type_member
  sig { returns(Elem) }
  def get = T.unsafe(nil)
end
class IntBox < Box
  Elem = type_member { { fixed: Integer } }
end
class Use
  def use = IntBox.new.get
end
```

### result

```rbs
class Box[Elem]
  extend T::Sig

  def get: -> Elem
end

class IntBox < Box[Integer]
end

class Use
  def use: -> Integer
end
```

## Fixed type_member in an includer binds the module type argument

### update

`sorbet/config`

```ruby
.
```

```ruby
module Container
  extend T::Sig
  extend T::Generic
  Elem = type_member
  sig { returns(T::Array[Elem]) }
  def items = []
end
class IntC
  extend T::Generic
  include Container
  Elem = type_member { { fixed: Integer } }
end
class Use
  def a = IntC.new.items
end
```

### result

```rbs
module Container[Elem]
  extend T::Sig

  def items: -> Array[Elem]
end

class IntC
  include Container[Integer]
end

class Use
  def a: -> Array[Integer]
end
```

## Enumerable with a fixed Elem

### update

`sorbet/config`

```ruby
.
```

```ruby
class Coll
  extend T::Sig
  extend T::Generic
  include Enumerable
  Elem = type_member { { fixed: Integer } }
  sig { override.params(blk: T.proc.params(x: Integer).void).void }
  def each(&blk) = nil
end
class Use
  def use = Coll.new.map { |x| x }
end
```

### result

```rbs
class Coll
  extend T::Sig
  include Enumerable[Integer]

  def each: { (Integer) -> void } -> void
end

class Use
  def use: -> Array[Integer]
end
```

## Generic subclass passes its type member to the superclass

### update

`sorbet/config`

```ruby
.
```

```ruby
class Box
  extend T::Sig
  extend T::Generic
  Elem = type_member
  sig { returns(Elem) }
  def get = T.unsafe(nil)
end
class SubBox < Box
  extend T::Generic
  Elem = type_member
end
class Use
  def a = SubBox[String].new.get
end
```

### result

```rbs
class Box[Elem]
  extend T::Sig

  def get: -> Elem
end

class SubBox[Elem] < Box[Elem]
end

class Use
  def a: -> String
end
```

## type_template is not a class type parameter

### update

`sorbet/config`

```ruby
.
```

```ruby
class Fac
  extend T::Sig
  extend T::Generic
  Item = type_template
  sig { returns(Item) }
  def self.make = T.unsafe(nil)
end
```

### result

```rbs
class Fac
  extend T::Sig

  def self.make: -> untyped
end
```

## Block param typed by a type_member keeps it

### update

`sorbet/config`

```ruby
.
```

```ruby
class Box
  extend T::Sig
  extend T::Generic
  Elem = type_member
  sig { params(v: Elem).void }
  def initialize(v) = @v = v
  sig { params(blk: T.proc.params(e: Elem).void).void }
  def each(&blk) = yield(@v)
end
class Use
  def a
    Box.new(1).each { |x| @x = x }
    @x
  end
end
```

### result

```rbs
class Box[Elem]
  extend T::Sig

  def initialize: (Elem v) -> void
  def each: { (Elem) -> void } -> void
end

class Use
  def a: -> Integer
end
```

## A type member does not leak from a receiver with unknown type arguments

### update

`sorbet/config`

```ruby
.
```

```ruby
class Box
  extend T::Sig
  extend T::Generic
  Elem = type_member
  sig { params(v: Elem).void }
  def initialize(v) = @v = v
  sig { returns(Elem) }
  def get = @v
end
class Use
  def c = Box.new(T.unsafe(nil)).get
  def e = T.let(T.unsafe(nil), Box[T.untyped]).get
end
```

### result

```rbs
class Box[Elem]
  extend T::Sig

  def initialize: (Elem v) -> void
  def get: -> Elem
end

class Use
  def c: -> untyped
  def e: -> untyped
end
```

## T::Class of a method type parameter resolves at the call site

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  sig { type_parameters(:U).params(k: T::Class[T.type_parameter(:U)]).returns(T.type_parameter(:U)) }
  def mk(k) = k.new
end
class Use
  def a = A.new.mk(String)
end
```

### result

```rbs
class A
  extend T::Sig

  def mk: [U] (Class k) -> U
end

class Use
  def a: -> String
end
```
