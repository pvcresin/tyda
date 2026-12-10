# Known Issues / Literal and Assignment

## A parenthesized multiple assignment

### update

```ruby
class A
  def m(v)
    (a, b = v)
    [a, b]
  end
end

A.new.m([1])
```

### result

```rbs
class A
  def m: (Array[Integer] v) -> [Integer?, Integer?]
end
```

## A double splat inside an array literal

### update

```ruby
class A
  def m
    h = { a: 1 }
    [**h]
  end
end
```

### result

```rbs
class A
  def m: -> [{ a: 1 }]
end
```

## A record indexed by the result of an unknown call

### update

```ruby
class Lookup
  NAMES = { "a" => :x, "b" => 1 }.freeze

  def find(source)
    key = source.name
    keep(NAMES[key])
  end

  def keep(value) = nil
end
```

### result

```rbs
class Lookup
  NAMES: { "a" => :x, "b" => 1 }

  def find: (untyped source) -> nil
  def keep: ((Integer | Symbol)? value) -> nil
end
```
