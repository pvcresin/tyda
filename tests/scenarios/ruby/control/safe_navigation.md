# Ruby / Control / Safe Navigation

## Basic safe navigation call

### update

```ruby
class String
  def upcase = "HELLO"
end

def foo(s) = s&.upcase
foo("hello")
```

### result

```rbs
class Object < BasicObject
  def foo: (String s) -> "HELLO"
end

class String
  def upcase: -> "HELLO"
end
```

## Method chain with safe navigation

### update

```ruby
def bar(x) = x&.to_s
bar(42)
```

```rbs
class Integer
  def to_s: -> String
end
```

### result

```rbs
class Object < BasicObject
  def bar: (Integer x) -> String
end
```

## Nilable receiver keeps nil in result

### update

```ruby
class Widget
  def name = "w"
end

def foo(w) = w&.name
foo(nil)
foo(Widget.new)
```

### result

```rbs
class Object < BasicObject
  def foo: (Widget? w) -> "w"?
end

class Widget
  def name: -> "w"
end
```

## Nil-only call preserves nil through a parameterized safe navigation

### update

```ruby
class SafeNavigationExample
  def nav(value)
    value&.to_s
  end
end

SafeNavigationExample.new.nav(nil)
```

### result

```rbs
class SafeNavigationExample
  def nav: (nil value) -> nil
end
```

## Plain dot call does not add nil

### update

```ruby
def baz(x) = x.to_s
baz(42)
```

```rbs
class Integer
  def to_s: -> String
end
```

### result

```rbs
class Object < BasicObject
  def baz: (Integer x) -> String
end
```

## Safe-nav truthy edge narrows the receiver for a later call

### update

```ruby
def bare(flag)
  v = flag ? "[x]" : nil
  return "" unless v&.length
  v.upcase
end
```

### result

```rbs
class Object < BasicObject
  def bare: (untyped flag) -> String
end
```

## Safe-nav truthy edge plus AND RHS uses the narrowed receiver

### update

```ruby
def in_and(flag)
  v = flag ? "[x]" : nil
  return 0 unless v&.start_with?("[") && v.end_with?("]")
  v.length
end
```

### result

```rbs
class Object < BasicObject
  def in_and: (untyped flag) -> (0 | 3)
end
```

## Chained safe navigation keeps nil through each call

### update

```rbs
class OptionalName
  def name: -> String?
end
```

```ruby
class OptionalName
  def blank_name? = name&.strip&.empty?
end
```

### result

```rbs
class OptionalName
  def blank_name?: -> bool?
end
```

## Return on a nil safe-nav chain narrows the receiver after it

### update

```ruby
class Cleaner
  # @rbs value: String?
  def run(value)
    return "" if value&.strip.nil?
    value
  end
end
```

### result

```rbs
class Cleaner
  def run: (String? value) -> String
end
```

## Return on safe-nav not equal to a literal narrows the receiver

### update

```ruby
class Checker
  # @rbs value: String?
  def run(value)
    return "" if value&.size != 3
    value
  end
end
```

### result

```rbs
class Checker
  def run: (String? value) -> String
end
```

## Safe navigation chain on an unknown receiver stays untyped

### update

```ruby
class Unknown
  def from_param(t) = t&.a&.b&.c&.d&.e&.f&.g&.h&.i&.j&.k&.l&.m&.n&.o&.p
  def from_ivar = @t&.a&.b&.c&.d&.e&.f&.g&.h&.i&.j&.k&.l&.m&.n&.o&.p
end
```

### result

```rbs
class Unknown
  def from_param: (untyped t) -> untyped
  def from_ivar: -> untyped
end
```

## Safe navigation chain on an instance variable calls each method on the non-nil receiver

### update

```ruby
class Leaf
  def name = "x"
  def parent = rand > 0.5 ? Branch.new(self) : nil
end

class Branch
  def initialize(leaf)
    @leaf = leaf
    @other = nil
  end

  def fill = @other = Leaf.new
  def upper = @leaf&.name&.upcase
  def far = @leaf&.parent&.upper&.size
  def filled = @other&.name&.length
end

Branch.new(Leaf.new)
Branch.new(nil)
```

### result

```rbs
class Branch
  def initialize: (Leaf? leaf) -> void
  def fill: -> Leaf
  def upper: -> String?
  def far: -> Integer?
  def filled: -> Integer?
end

class Leaf
  def name: -> "x"
  def parent: -> Branch?
end
```

## Safe navigation chain on a parameter resolves from the call sites

### update

```ruby
class Item
  def label = "item"
  def owner = rand > 0.5 ? Owner.new : nil
end

class Owner
  def item = rand > 0.5 ? Item.new : nil
end

class Reader
  def label_of(owner) = owner&.item&.owner&.item&.label
  def size_of(owner) = owner&.item&.label&.size
  def never_nil(owner) = owner&.item
  def use
    label_of(Owner.new)
    label_of(nil)
    size_of(Owner.new)
    never_nil(Owner.new)
  end
end
```

### result

```rbs
class Item
  def label: -> "item"
  def owner: -> Owner?
end

class Owner
  def item: -> Item?
end

class Reader
  def label_of: (Owner? owner) -> "item"?
  def size_of: (Owner owner) -> 4?
  def never_nil: (Owner owner) -> Item?
  def use: -> Item?
end
```

## Safe navigation chain on a method defined later

### update

```ruby
class Later
  def size_of_name = entry&.name&.size
  def size_of_optional_name = optional_entry&.name&.size
  def entry = Entry.new
  def optional_entry = rand > 0.5 ? Entry.new : nil
end

class Entry
  def name = "entry"
end
```

### result

```rbs
class Entry
  def name: -> "entry"
end

class Later
  def size_of_name: -> Integer
  def size_of_optional_name: -> Integer?
  def entry: -> Entry
  def optional_entry: -> Entry?
end
```

## Safe navigation that returns its receiver keeps the receiver type

### update

```ruby
class Passing
  def same(t) = t&.itself&.tap { }&.then { _1 }
  def text(t) = t&.itself&.tap { }&.then { _1 }&.to_s
  def use
    same(1)
    same(nil)
    text(1)
    text(nil)
  end
end
```

### result

```rbs
class Passing
  def same: (Integer? t) -> Integer?
  def text: (Integer? t) -> String?
  def use: -> String?
end
```

## Safe navigation chain on a yielded value

### update

```ruby
class Yielding
  def name_size = yield&.name&.size
  def use
    name_size { Named.new }
    name_size { nil }
  end
end

class Named
  def name = "named"
end
```

### result

```rbs
class Named
  def name: -> "named"
end

class Yielding
  def name_size: { () -> Named? } -> Integer?
  def use: -> nil
end
```
