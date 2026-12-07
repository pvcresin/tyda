# Known Issues / Sorbet Struct and Enum

## T::Struct gets a keyword initialize

### update

`sorbet/config`

```ruby
.
```

```ruby
class User < T::Struct
  const :name, String
  prop :age, Integer, default: 0
  prop :nick, T.nilable(String)
  const :tags, T::Array[String], factory: -> { [] }
end
```

### result

```rbs
class User < T::Struct
  def initialize: (name: String, ?age: Integer, ?nick: String?, ?tags: Array[String]) -> void
  def name: -> String
  def age: -> Integer
  def age=: (Integer age) -> Integer
  def nick: -> String?
  def nick=: (String? nick) -> String?
  def tags: -> Array[String]
end
```

## T::Boolean prop type becomes bool

### update

`sorbet/config`

```ruby
.
```

```ruby
class P < T::Struct
  const :a, T::Boolean
end
```

### result

```rbs
class P < T::Struct
  def a: -> bool
end
```

## Tuple, shape, and proc prop types convert like sig types

### update

`sorbet/config`

```ruby
.
```

```ruby
class P < T::Struct
  const :g, [Integer, String]
  const :h, {k: Integer}
  const :i, T.proc.returns(Integer)
end
```

### result

```rbs
class P < T::Struct
  def g: -> [Integer, String]
  def h: -> { k: Integer }
  def i: -> ^() -> Integer
end
```

## immutable prop has no setter

### update

`sorbet/config`

```ruby
.
```

```ruby
class P < T::Struct
  prop :a, String, immutable: true
end
```

### result

```rbs
class P < T::Struct
  def a: -> String
end
```

## T::Enum values are emitted as constants

### update

`sorbet/config`

```ruby
.
```

```ruby
class Suit < T::Enum
  enums do
    Hearts = new
    Spades = new("spades")
  end
end
```

### result

```rbs
class Suit < T::Enum
  Hearts: Suit
  Spades: Suit
end
```

## T::Enum class methods return the enum

### update

`sorbet/config`

```ruby
.
```

```ruby
class Suit < T::Enum
  enums do
    Hearts = new
  end
end
class Use
  def c = Suit.values
  def d = Suit.deserialize("hearts")
  def e = Suit.try_deserialize("x")
end
```

### result

```rbs
class Suit < T::Enum
end

class Use
  def c: -> Array[Suit]
  def d: -> Suit
  def e: -> Suit?
end
```

## Enum value types in a sig become the enum class

### update

`sorbet/config`

```ruby
.
```

```ruby
class Suit < T::Enum
  enums do
    Hearts = new
    Spades = new
  end
end
class A
  extend T::Sig
  sig { params(s: T.any(Suit::Hearts, Suit::Spades)).returns(Suit::Hearts) }
  def a(s) = Suit::Hearts
end
```

### result

```rbs
class A
  extend T::Sig

  def a: (Suit s) -> Suit
end

class Suit < T::Enum
end
```
