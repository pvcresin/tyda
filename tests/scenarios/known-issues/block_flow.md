# Known Issues / Block Flow

## A local assigned in a `super` block keeps the assigned value

### update

```ruby
class Base
  def pair = yield(1, "a")

  def direct
    out = nil
    pair { |number, label| out = [number, label] }
    out
  end
end

class Child < Base
  def pair
    out = nil
    super { |number, label| out = [number, label] }
    out
  end
end
```

### result

```rbs
class Base
  def pair: [R] { (Integer, String) -> R } -> R
  def direct: -> [1, "a"]
end

class Child < Base
  def pair: -> [1, "a"]
end
```

## A block passed on to a call known only later takes its block parameters

### update

```ruby
class Bag
  def initialize
    @items = [1, 2]
  end

  def each(&block)
    @items.each(&block)
  end

  def run_later(&block)
    Later.new.run(&block)
  end

  def open(path, &)
    File.open(path, &)
  end
end

class Later
  def run
    yield :done
  end
end
```

### result

```rbs
class Bag
  def initialize: -> void
  def each: ?{ (Integer) -> untyped } -> [1, 2]
  def run_later: [R] ?{ (Symbol) -> R } -> R
  def open: [R] (untyped path) ?{ (File) -> R } -> R
end

class Later
  def run: [R] { (Symbol) -> R } -> R
end
```

## An optional block passed on to a core method also returns the result without a block

### update

```ruby
module BlocklessOpen
  def self.open_file(path, &block)
    File.open(path, &block)
  end
end
```

### result

```rbs
module BlocklessOpen
  def self.open_file: [R] (untyped path) ?{ (File) -> R } -> (File | R)
end
```
