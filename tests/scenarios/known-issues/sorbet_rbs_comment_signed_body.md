# Known Issues / Sorbet RBS Comment Signed Body

## Ivars written in a signed initialize keep their types

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  #: -> void
  def initialize
    @x = 42
    @list = [] #: Array[Integer]
  end

  def gx = @x
  def list = @list
end
```

### result

```rbs
class A
  def initialize: -> void
  def gx: -> 42
  def list: -> Array[Integer]
end
```

## An ivar written in a signed method keeps its type

### update

```ruby
class A
  #: -> void
  def m
    @y = 42
  end

  def gy = @y
end
```

### result

```rbs
class A
  def m: -> void
  def gy: -> 42
end
```

## A write in a signed method joins the unsigned writes of the ivar

### update

```ruby
class A
  def initialize
    @x = 42
  end

  #: -> void
  def reset
    @x = 0
  end

  def gx = @x
end
```

### result

```rbs
class A
  def initialize: -> void
  def reset: -> void
  def gx: -> (0 | 42)
end
```

## A memoized ivar in a signed method keeps its declared type

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  #: -> Integer
  def foo
    @x ||= 42 #: Integer?
  end

  def gx = @x
end
```

### result

```rbs
class A
  def foo: -> Integer
  def gx: -> Integer?
end
```

## A signed method body passes argument types to callees

### update

`sorbet/config`

```ruby
.
```

```ruby
class K
  #: (Integer) -> void
  def m(x)
    helper(x)
  end

  def helper(a)
    a.to_s
    1
  end
end
```

### result

```rbs
class K
  def m: (Integer x) -> void
  def helper: (Integer a) -> 1
end
```

## A typed block call result is known in a signed method

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  #: { (Integer) -> String } -> void
  def m(&blk)
    @r = blk.call(1)
    @s = yield 1
  end

  def gr = @r
  def gs = @s
end
```

### result

```rbs
class A
  def m: { (Integer) -> String } -> void
  def gr: -> String
  def gs: -> String
end
```
