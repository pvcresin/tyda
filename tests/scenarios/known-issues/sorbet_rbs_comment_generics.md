# Known Issues / Sorbet RBS Comment Generics

## A lower bound of a class type parameter is kept

### update

`sorbet/config`

```ruby
.
```

```ruby
#: [E > Numeric]
class B4; end
```

### result

```rbs
class B4[E > Numeric]
end
```

## A default of a bounded class type parameter is kept

### update

`sorbet/config`

```ruby
.
```

```ruby
#: [U < Numeric = Integer]
class B6; end
```

### result

```rbs
class B6[U < Numeric = Integer]
end
```

## A default from @rbs generic is kept

### update

```ruby
# @rbs generic U < Numeric = Integer
class B7; end
```

### result

```rbs
class B7[U < Numeric = Integer]
end
```

## A type template on class << self is not a class type parameter

### update

`sorbet/config`

```ruby
.
```

```ruby
module Factory
  #: [InstanceType]
  class << self
    #: -> InstanceType
    def make; end
  end
end
```

### result

```rbs
module Factory
  def self.make: -> untyped
end
```

## An ivar reader of a generic class is substituted for the caller

### update

`sorbet/config`

```ruby
.
```

```ruby
#: [E]
class Box
  #: (E) -> void
  def initialize(e)
    @e = e
  end

  def get = @e
end

class User
  def a = Box.new(1).get
end
```

### result

```rbs
class Box[E]
  def initialize: (E e) -> void
  def get: -> E
end

class User
  def a: -> Integer
end
```

## A typed attribute of a generic class is substituted for the caller

### update

`sorbet/config`

```ruby
.
```

```ruby
#: [U]
class G2
  #: U
  attr_reader :u

  #: (U) -> void
  def initialize(u)
    @u = u
  end
end

class User
  def b = G2.new(1).u
end
```

### result

```rbs
class G2[U]
  def u: -> U
  def initialize: (U u) -> void
end

class User
  def b: -> Integer
end
```

## A method of an included generic module does not leak its type parameter

### update

`sorbet/config`

```ruby
.
```

```ruby
#: [Elem]
module BoxLike
  #: (Elem) -> Elem
  def id(x) = x
end

class C
  include BoxLike

  def go = id(1)
end
```

### result

```rbs
module BoxLike[Elem]
  def id: (Elem x) -> Elem
end

class C
  include BoxLike[untyped]

  def go: -> untyped
end
```

## Type arguments of a singleton type are kept

### update

`sorbet/config`

```ruby
.
```

```ruby
class GS
  #: -> singleton(GS)[GS, Integer]
  def self.k = raise
end
```

### result

```rbs
class GS
  def self.k: -> singleton(GS)[GS, Integer]
end
```

## T::Array in an ivar assertion is Array

### update

`sorbet/config`

```ruby
.
```

```ruby
#: [E]
class Box
  def initialize
    @elems = [] #: T::Array[E]
  end

  def elems = @elems
end
```

### result

```rbs
class Box[E]
  def initialize: -> void
  def elems: -> Array[E]
end
```

## T::Array and T::Boolean in an RBS comment signature

### update

`sorbet/config`

```ruby
.
```

```ruby
class K
  #: (T::Array[Integer] xs) -> T::Boolean
  def m(xs) = true
end
```

### result

```rbs
class K
  def m: (Array[Integer] xs) -> bool
end
```

## T::Hash in a local assertion is Hash

### update

`sorbet/config`

```ruby
.
```

```ruby
class K
  def f
    x = {} #: T::Hash[Symbol, Integer]
    x.values
  end
end
```

### result

```rbs
class K
  def f: -> Array[Integer]
end
```
