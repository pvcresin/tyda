# Known Issues / RBS Inline Parameter Annotations

## Anonymous splat parameters take @rbs *: and **: types

### update

```ruby
class C
  # @rbs *: String
  # @rbs **: bool
  def bar(*, **) = nil
end
```

### result

```rbs
class C
  def bar: (*String, **bool) -> nil
end
```

## An anonymous block parameter takes the @rbs &: type

### update

```ruby
class C
  # @rbs &: () -> void
  def bar(&) = nil
end
```

### result

```rbs
class C
  def bar: { () -> void } -> nil
end
```

## @rbs &: applies to a named block parameter

### update

```ruby
class C
  # @rbs &: () -> void
  def qux(&blk) = nil
end
```

### result

```rbs
class C
  def qux: { () -> void } -> nil
end
```

## An optional block from @rbs &block: ?

### update

```ruby
class C
  # @rbs &block: ? () -> untyped
  def baz(&block) = nil
end
```

### result

```rbs
class C
  def baz: ?{ () -> untyped } -> nil
end
```

## A block self binding from @rbs &block

### update

```ruby
class C
  # @rbs &block: (String) [self: Symbol] -> Integer
  def foo(&block) = nil
end
```

### result

```rbs
class C
  def foo: { (String) [self: Symbol] -> Integer } -> nil
end
```

## @rbs &block on a method without a block parameter

### update

```ruby
class C
  # @rbs &block: () -> void
  def foo(x) = nil
end
```

### result

```rbs
class C
  def foo: (untyped x) { () -> void } -> nil
end
```
