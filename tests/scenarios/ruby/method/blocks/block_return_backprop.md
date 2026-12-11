# Ruby / Method / Blocks / Block Return Back-Propagation

## yield result becomes block sig return and method return

### update

```ruby
class C
  def run(n)
    yield 1.0
  end
end

C.new.run(12) { |x| "ok" }
```

### result

```rbs
class C
  def run: [R] (Integer n) { (Float) -> R } -> R
end
```

## block.call result back-propagates from the call-site block body

### update

```ruby
class C
  def run(n, &b)
    b.call(1.0)
  end
end

C.new.run(12) { |x| "ok" }
```

### result

```rbs
class C
  def run: [R] (Integer n) { (Float) -> R } -> R
end
```

## it parameter block return back-propagates

### update

```ruby
class C
  def run(&b)
    b.call(1)
  end
end

C.new.run { it }
```

### result

```rbs
class C
  def run: [R] { (Integer) -> R } -> R
end
```

## numbered parameter block return back-propagates

### update

```ruby
class C
  def run(&b)
    b.call(1, "")
  end
end

C.new.run { [_1, _2] }
```

### result

```rbs
class C
  def run: [R] { (Integer, String) -> R } -> R
end
```

## bare yield call back-propagates the block body return

### update

```ruby
def run(n)
  yield 1.0
end

run(12) { |x| "ok" }
```

### result

```rbs
class Object < BasicObject
  def run: [R] (Integer n) { (Float) -> R } -> R
end
```

## safe navigation waits for a yielded return type

### update

```ruby
class C
  def self.to_text
    yield&.to_s
  end

  def self.from_nil = to_text { nil }
  def self.from_string = to_text { "ready" }
end
```

### result

```rbs
class C
  def self.to_text: { () -> "ready"? } -> String?
  def self.from_nil: -> nil
  def self.from_string: -> String
end
```

## Block passed to new records its return in initialize

### update

```ruby
class Foo
  def initialize(n)
    yield "x"
  end
end

class Builder
  def build = Foo.new(1) { |x| x.size }
end
```

### result

```rbs
class Builder
  def build: -> Foo
end

class Foo
  def initialize: (Integer n) { (String) -> 1 } -> void
end
```

## A call reads its own block's value from a method defined later

### update

```ruby
class Guarded
  def one = guarded { 1 }

  def name = guarded { "name" }

  def use_one = take(one)

  def take(value) = nil

  def guarded
    return yield if ready?
    raise "not ready"
  end
end
```

### result

```rbs
class Guarded
  def one: -> 1
  def name: -> "name"
  def use_one: -> nil
  def take: (Integer value) -> nil
  def guarded: [R] { () -> R } -> R
end
```

## Another call's block value does not stand in for an unknown one

```yaml
known_issue: true
```

### update

```ruby
class Checkout
  def revision
    guarded { find_revision }
  end

  def contains?(name)
    guarded { "main".include?(name) }
  end

  def reset
    record("reset", revision) { |values| values }
  end

  def record(*values)
    yield(values)
  end

  def guarded
    return yield if ready?
    raise "not ready"
  end
end
```

### result

```rbs
class Checkout
  def revision: -> untyped
  def contains?: (untyped name) -> bool
  def reset: -> untyped
  def record: [R] (*untyped values) { (Array[untyped]) -> R } -> R
  def guarded: [R] { () -> R } -> R
end
```
