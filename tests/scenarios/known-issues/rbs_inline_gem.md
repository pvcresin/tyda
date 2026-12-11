# Known Issues / rbs-inline Gem Syntax

## Data.define member types from #: comments

### update

```ruby
Account = Data.define(
  :id,    #: Integer
  :email, #: String
)
```

### result

```rbs
class Account < Data
  def id: -> Integer
  def email: -> String
  def initialize: (id: Integer, email: String) -> void
  def self.members: -> Array[:email | :id]
  def with: (?id: Integer, ?email: String) -> Account
end
```

## Data.define with a block and member types

### update

```ruby
Coord = Data.define(
  :lat, #: Float
  :lng  #: Float
) do
  def pair = [lat, lng]
end
```

### result

```rbs
class Coord < Data
  def lat: -> Float
  def lng: -> Float
  def initialize: (lat: Float, lng: Float) -> void
  def self.members: -> Array[:lat | :lng]
  def with: (?lat: Float, ?lng: Float) -> Coord
  def pair: -> [Float, Float]
end
```

## Struct.new member types from #: comments

### update

```ruby
Account = Struct.new(
  :id,    #: Integer
  :email, #: String
)
```

### result

```rbs
class Account < Struct[Integer | String]
  def id: -> Integer
  def id=: (Integer id) -> Integer
  def email: -> String
  def email=: (String email) -> String
  def initialize: (?Integer id, ?String email) -> void
  def self.members: -> Array[:email | :id]
end
```

## @rbs! declarations in a class with no other members

### update

```ruby
class Foo
  # @rbs!
  #   type t = String | Integer
  #
  # @rbs!
  #   interface _Hello
  #     def world: () -> void
  #   end
end
```

### result

```rbs
class Foo
  type t = String | Integer

  interface _Hello
    def world: () -> void
  end
end
```

## Top-level @rbs! declarations

### update

```ruby
# @rbs!
#   interface _Named
#     def name: () -> String
#   end

class G
  #: (_Named) -> String
  def greet(x) = x.name
end
```

### result

```rbs
interface _Named
  def name: () -> String
end

class G
  def greet: (_Named x) -> String
end
```

## One-line @rbs! type alias

### update

```ruby
module Foo
  # @rbs! type bar = Symbol

  #: () -> bar
  def b = :x
end
```

### result

```rbs
module Foo
  type bar = Symbol

  def b: -> bar
end
```

## @rbs use with an alias name

### update

```ruby
# @rbs use Foo::Bar as Baz

module Foo
  class Bar
    def v = 1
  end
end

class User
  #: (Baz) -> Integer
  def take(b) = b.v
end
```

### result

```rbs
module Foo
end

class Foo::Bar
  def v: -> 1
end

class User
  def take: (Foo::Bar b) -> Integer
end
```

## @rbs use with a plain name

### update

```ruby
# @rbs use Foo::Bar

module Foo
  class Bar
    def v = 1
  end
end

class User
  #: (Bar) -> Integer
  def take(b) = b.v
end
```

### result

```rbs
module Foo
end

class Foo::Bar
  def v: -> 1
end

class User
  def take: (Foo::Bar b) -> Integer
end
```

## include of a source generic module binds its type parameter

### update

```ruby
# @rbs generic T
module Holder
  #: () -> T
  def held = raise
end

class IntHolder
  include Holder #[Integer]

  def use = held
end
```

### result

```rbs
module Holder[T]
  def held: -> T
end

class IntHolder
  include Holder[Integer]

  def use: -> Integer
end
```

## Superclass #[] type arguments bind a source generic class

### update

```ruby
# @rbs generic T
class Base
  #: () -> T
  def bv = raise
end

class Child < Base #[Integer]
  def use = bv
end
```

### result

```rbs
class Base[T]
  def bv: -> T
end

class Child < Base[Integer]
  def use: -> Integer
end
```

## @rbs inherits sets the superclass type arguments

### update

```ruby
# @rbs inherits Array[String]
class Baz < Array
  def head = first
end
```

### result

```rbs
class Baz < Array[String]
  def head: -> String?
end
```

## @rbs generic with a comment keeps the type parameter

### update

```ruby
# @rbs generic T -- the element
class A3
end
```

### result

```rbs
class A3[T]
end
```

## module-self with a comma list

### update

```ruby
# @rbs module-self BasicObject, Integer
module Foo
  def foo = 1
end
```

### result

```rbs
module Foo : BasicObject, Integer
  def foo: -> 1
end
```

## @rbs self.@ivar declares a class instance variable

### update

```ruby
class Reg
  # @rbs self.@count: Integer

  def self.count = @count
end
```

### result

```rbs
class Reg
  self.@count: Integer

  def self.count: -> Integer
end
```

## One-line @rbs! self.@ivar in class << self

### update

```ruby
class Reg
  class << self
    # @rbs! self.@name: String
    def name2 = @name
  end
end
```

### result

```rbs
class Reg
  self.@name: String

  def self.name2: -> String
end
```

## An @rbs method type without parentheses

### update

```ruby
class C
  # @rbs -> untyped
  def foo = 1
end
```

### result

```rbs
class C
  def foo: -> untyped
end
```

## RBS annotations from @rbs %a are kept

### update

```ruby
class C
  # @rbs %a{pure}
  # @rbs return: String?
  def f()
  end
end
```

### result

```rbs
class C
  %a{pure}
  def f: -> String?
end
```

## #: ... takes the super method type

### update

```ruby
class P
  #: () -> String
  def foo = "a"
end
class C < P
  #: ...
  def foo = nil
end
```

### result

```rbs
class C < P
  def foo: -> String
end

class P
  def foo: -> String
end
```

## #: overload followed by #: ... adds the super method type

### update

```ruby
class P
  #: () -> String
  def bar = "s"
end
class C < P
  #: () -> void
  #: ...
  def bar = nil
end
```

### result

```rbs
class C < P
  def bar: -> void
         | -> String
end

class P
  def bar: -> String
end
```

## @rbs override takes the super method type

### update

```ruby
class P
  #: (Integer) -> String
  def length(x) = x.to_s
end
class C < P
  # @rbs override
  def length(x) = nil
end
```

### result

```rbs
class C < P
  def length: (Integer x) -> String
end

class P
  def length: (Integer x) -> String
end
```

## @rbs override of a core method takes the RBS type

### update

```ruby
class Foo < String
  # @rbs override
  def length = 1
end
```

### result

```rbs
class Foo < String
  def length: -> Integer
end
```
