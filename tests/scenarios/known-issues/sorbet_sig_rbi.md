# Known Issues / Sorbet RBI Input

## RBI sig types a source method

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def foo(x) = x
end
```

```rbi
class A
  sig { params(x: Integer).returns(String) }
  def foo(x); end
end
```

### result

```rbs
class A
  def foo: (Integer x) -> String
end
```

## RBI block type types a source method

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def each_x = yield 1
end
class Use
  def a = A.new.each_x { |x| x }
end
```

```rbi
class A
  sig { params(blk: T.proc.params(x: String).returns(Symbol)).returns(Symbol) }
  def each_x(&blk); end
end
```

### result

```rbs
class A
  def each_x: { (String) -> Symbol } -> Symbol
end

class Use
  def a: -> Symbol
end
```

## RBI type alias is expanded for a source method

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def id(x) = x
end
```

```rbi
class A
  Num = T.type_alias { T.any(Integer, Float) }
  sig { params(x: Num).returns(Num) }
  def id(x); end
end
```

### result

```rbs
class A
  def id: ((Integer | Float) x) -> (Integer | Float)
end
```

## RBI T.let constant types a source constant

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def self.compute = 1
  LIMIT = compute
  def lim = LIMIT
end
```

```rbi
class A
  LIMIT = T.let(T.unsafe(nil), Integer)
end
```

### result

```rbs
class A
  LIMIT: Integer

  def self.compute: -> 1
  def lim: -> Integer
end
```

## RBI initialize T.let declares an ivar

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def get = @v
end
```

```rbi
class A
  sig { void }
  def initialize
    @v = T.let(T.unsafe(nil), String)
  end
end
```

### result

```rbs
class A
  def get: -> String
end
```

## RBI type_member binds a source generic class

### update

`sorbet/config`

```ruby
.
```

```ruby
class Box
  def initialize(v) = @v = v
  def get = @v
end
class Use
  def a = Box.new(1).get
end
```

```rbi
class Box
  extend T::Generic
  Elem = type_member
  sig { params(v: Elem).void }
  def initialize(v); end
  sig { returns(Elem) }
  def get; end
end
```

### result

```rbs
class Box[Elem]
  def initialize: (Elem v) -> void
  def get: -> Elem
end

class Use
  def a: -> Integer
end
```
