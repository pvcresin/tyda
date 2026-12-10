# Known Issues / Collection Mutation

## Iterating an array joined around an untyped part keeps only the last literal

### update

```ruby
class Order
  def columns(more)
    columns = ["type"] + more + ["last"]
    columns.each { |field| field }
  end
end
```

### result

```rbs
class Order
  def columns: (untyped more) -> Array[untyped]
end
```

## A block over a parameter whose callers pass another method's return keeps untyped elements

### update

```ruby
class Cli
  def parse(argv) = argv.map(&:to_s)

  def run(argv)
    collect(parse(argv))
  end

  def collect(args)
    names = []
    args.each { |arg| names << arg }
    names
  end
end

Cli.new.run(["a"])
```

### result

```rbs
class Cli
  def parse: (Array[String] argv) -> Array[String]
  def run: (Array[String] argv) -> Array[String]
  def collect: (Array[String] args) -> Array[String]
end
```

## An unknown value written at an unknown index stays in the element type

### update

```ruby
class Slots
  def fill(index)
    names = ["a"]
    slots = [1, 2]
    slots[index] = names[index]
    slots
  end
end
```

### result

```rbs
class Slots
  def fill: (untyped index) -> Array[untyped]
end
```

## An array ivar pushed in another method is not a tuple

### update

```ruby
class Bag
  def initialize
    @items = []
  end

  def add = @items << "s"
  def get = @items
end
```

### result

```rbs
class Bag
  def initialize: -> void
  def add: -> Array["s"]
  def get: -> Array["s"]
end
```

## A seeded array ivar pushed in another method is not a tuple

### update

```ruby
class Seeded
  def initialize
    @items = [0]
  end

  def add
    @items << 1
  end

  def items
    @items
  end
end
```

### result

```rbs
class Seeded
  def initialize: -> void
  def add: -> Array[0 | 1]
  def items: -> Array[0 | 1]
end
```
