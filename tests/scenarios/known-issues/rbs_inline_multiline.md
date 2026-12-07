# Known Issues / RBS Inline Multi-line Annotations

## An @rbs overload continues on an indented line

### update

```ruby
class C
  # @rbs (Integer, Integer) -> Integer
  #    | (Float, Float) -> Float
  def add(x, y) = x + y
end
```

### result

```rbs
class C
  def add: (Integer x, Integer y) -> Integer
         | (Float x, Float y) -> Float
end
```

## An @rbs overload continues on two indented lines

### update

```ruby
class C
  # @rbs (Integer) -> Integer
  #    | (String) -> String
  #    | (Symbol) -> Symbol
  def id(x) = x
end
```

### result

```rbs
class C
  def id: (Integer x) -> Integer
        | (String x) -> String
        | (Symbol x) -> Symbol
end
```

## A #: method type continues on indented lines

### update

```ruby
class C
  #: (
  #    String
  #  ) -> Integer
  def len(s) = s.size
end
```

### result

```rbs
class C
  def len: (String s) -> Integer
end
```

## An @rbs method type continues on an indented line

### update

```ruby
class C
  # @rbs (String,
  #       Integer) -> Integer
  def len(s, n) = 1
end
```

### result

```rbs
class C
  def len: (String s, Integer n) -> Integer
end
```

## An @rbs parameter type continues on indented lines

### update

```ruby
class C
  # @rbs x: Array[
  #   Integer
  #   ]
  def f(x) = x
end
```

### result

```rbs
class C
  def f: (Array[Integer] x) -> Array[Integer]
end
```

## An @rbs parameter description continues on an indented line

### update

```ruby
class C
  # @rbs x: Integer -- the first
  #   operand continues here
  # @rbs return: Integer
  def add(x) = x
end
```

### result

```rbs
class C
  def add: (Integer x) -> Integer
end
```

## A #: method type continues with #| without Sorbet

### update

```ruby
class C
  #: (
  #|   String
  #| ) -> Integer
  def len(s) = s.size
end
```

### result

```rbs
class C
  def len: (String s) -> Integer
end
```

## A #: return type continues with #| without Sorbet

### update

```ruby
class C
  #: (String) -> Hash[
  #|   Symbol,
  #|   String
  #| ]
  def h(s) = {}
end
```

### result

```rbs
class C
  def h: (String s) -> Hash[Symbol, String]
end
```

## A trailing #: return type after a multi-line parameter list

### update

```ruby
class C
  def foo(
      x,
      y
    ) #: void
  end
end
```

### result

```rbs
class C
  def foo: (untyped x, untyped y) -> void
end
```
