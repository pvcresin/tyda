# Known Issues / RBS Inline Embedded Declarations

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

## class-alias with an explicit class name

### update

```ruby
MyString = make_class #: class-alias String
```

### result

```rbs
class MyString = String
```
