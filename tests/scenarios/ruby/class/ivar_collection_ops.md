# Ruby / Class / Instance Variable Collection Operations

## Mutating write on an instance variable returns the pushed array

```yaml
known_issue: true
```

### update

```ruby
class Builder
  def initialize
    @items = []
  end

  def add
    @items << 1
  end
end
```

### result

```rbs
class Builder
  def initialize: -> void
  def add: -> Array[1]
end
```

## Appending inside a block to an ivar from initialize gives an array

### update

```ruby
class Pool
  def initialize
    @history = []
  end

  def locked = yield

  def stat(event)
    info = { event: event, at: 1 }
    locked { @history << info }
  end
end
```

### result

```rbs
class Pool
  def initialize: -> void
  def locked: [R] { () -> R } -> R
  def stat: (untyped event) -> Array[{ event: untyped, at: 1 }]
end
```

## Appending in a loop inside a yielding block gives an array

### update

```ruby
class Svc
  def locked(name)
    Locker.acquire(name) { yield }
  end

  def call(choices)
    @votes = []
    locked("x") do
      choices.each { |choice| @votes << Integer(choice) }
    end
    @votes
  end
end
```

### result

```rbs
class Svc
  def locked: (String name) { () -> untyped } -> untyped
  def call: (untyped choices) -> Array[Integer]
end
```

## Pushing after a block keeps the elements the block appended

### update

```ruby
class App
  def default_task_name = "default"

  def collect(args)
    @tasks = []
    args.each do |arg|
      @tasks << arg unless arg.start_with?("-")
    end
    @tasks.push(default_task_name) if @tasks.empty?
  end

  def prepend_local(args)
    names = []
    args.each { |arg| names << arg }
    names.unshift("first")
  end

  def concat_local(args)
    names = []
    args.each { |arg| names << arg }
    names.concat(["last"])
  end
end

App.new.collect(["a"])
App.new.prepend_local(["a"])
App.new.concat_local(["a"])
```

### result

```rbs
class App
  def default_task_name: -> "default"
  def collect: (Array[String] args) -> Array[String]?
  def prepend_local: (Array[String] args) -> Array[String]
  def concat_local: (Array[String] args) -> Array[String]
end
```

## Pushing after a block keeps the elements of an array that had elements before

### update

```ruby
class Seeded
  def collect(args)
    names = [3]
    args.each { |arg| names << arg }
    names.push(1)
  end
end

Seeded.new.collect(["a"])
```

### result

```rbs
class Seeded
  def collect: (Array[String] args) -> Array[String | 1 | 3]
end
```

## The first element of an array a block filled holds the appended elements

### update

```ruby
class Head
  def first_name(args)
    names = []
    args.each { |arg| names << arg }
    names.first
  end
end

Head.new.first_name(["a"])
```

### result

```rbs
class Head
  def first_name: (Array[String] args) -> String?
end
```

## Pushing to an array of unknown elements keeps them unknown

### update

```ruby
class Names
  def collect(args)
    names = []
    args.each { |arg| names << arg }
    names.push(1)
  end
end
```

### result

```rbs
class Names
  def collect: (untyped args) -> Array[untyped]
end
```

## Adding an unknown array with += keeps the elements unknown

### update

```ruby
class Joined
  def join_then_push(rows)
    names = []
    names += rows.map(&:name)
    names << 1
  end

  def join_seeded(rows)
    names = [1]
    names += rows
    names << 2
  end
end
```

### result

```rbs
class Joined
  def join_then_push: (untyped rows) -> Array[untyped]
  def join_seeded: (untyped rows) -> Array[untyped]
end
```

## Instance variable mutating write returns the same type as a read

```yaml
known_issue: true
```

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

## Clearing an instance variable preserves its shared element summary

### update

```ruby
class Resettable
  def initialize
    @items = [1]
  end

  def clear_items
    @items.clear
  end

  def return_clear_items
    return @items.clear
  end

  def assign_clear_items
    result = @items.clear
    result
  end

  def items
    @items
  end
end
```

### result

```rbs
class Resettable
  def initialize: -> void
  def clear_items: -> [ ]
  def return_clear_items: -> [ ]
  def assign_clear_items: -> [ ]
  def items: -> Array[1]
end
```

## Source-defined Array#clear keeps its return type

### update

```ruby
class Array
  def clear = :custom
end

class ClearOverride
  def clear_items = [1].clear
end
```

### result

```rbs
class Array[unchecked out E]
  def clear: -> :custom
end

class ClearOverride
  def clear_items: -> :custom
end
```

## Hash `merge!` on an instance variable returns the merged hash

```yaml
known_issue: true
```

### update

```ruby
class Config
  def initialize
    @options = { verbose: false }
  end

  def enable
    @options.merge!(verbose: true)
  end

  def options
    @options
  end
end
```

### result

```rbs
class Config
  def initialize: -> void
  def enable: -> { verbose: true }
  def options: -> { verbose: bool }
end
```

## Block iteration on an instance variable infers the element type

### update

```ruby
class Numbers
  def initialize
    @values = [1, 2, 3]
  end

  def doubled
    @values.map { |n| n * 2 }
  end

  def evens
    @values.select { |n| n.even? }
  end

  def total
    @values.reduce(0) { |sum, n| sum + n }
  end
end
```

### result

```rbs
class Numbers
  def initialize: -> void
  def doubled: -> Array[Integer]
  def evens: -> Array[1 | 2 | 3]
  def total: -> Integer
end
```

## Same-method read sees an instance variable string append

### update

```ruby
class Builder
  def run
    @text = "a"
    @text << "b"
    @text
  end
end
```

### result

```rbs
class Builder
  def run: -> String
end
```

## An instance variable read after an append keeps the element

### update

```ruby
class AppendInPlace
  def run
    @items = [0]
    @items << 1
    @items
  end
end
```

### result

```rbs
class AppendInPlace
  def run: -> [0, 1]
end
```

## An instance variable Hash keeps a key written in the same method

### update

```ruby
class IndexWriteInPlace
  def run
    @table = {}
    @table[:a] = 1
    @table
  end
end
```

### result

```rbs
class IndexWriteInPlace
  def run: -> Hash[:a, 1]
end
```

## Concatenating another method's return keeps its elements

```yaml
known_issue: true
```

### update

```ruby
class Claims
  def compute(records)
    destroys = []
    _creates, removed = diff(records)
    destroys.concat(removed)
    destroys << :extra
  end

  def names = [:a].concat(more_names)

  def diff(records) = [[records], [:stale]]

  def more_names = [:b]
end
```

### result

```rbs
class Claims
  def compute: (untyped records) -> [:stale, :extra]
  def names: -> [:a, :b]
  def diff: [R] (R records) -> [[R], [:stale]]
  def more_names: -> [:b]
end
```
