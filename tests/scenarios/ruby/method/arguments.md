# Ruby / Method / Arguments

## Apply anonymous rest parameter to signature

### update

```ruby
def capture(*) = 1
```

### result

```rbs
class Object < BasicObject
  def capture: (*untyped) -> 1
end
```

## Apply anonymous block parameter to signature

### update

```ruby
def wrap(*, **, &) = nil
```

### result

```rbs
class Object < BasicObject
  def wrap: (*untyped, **untyped) ?{ (?) -> untyped } -> nil
end
```

## Underscore method names without parentheses

### update

```ruby
def _(x) = x
def __ = :arg
def ___(x) = x

def underscore_arg = _ __
def underscore_nested = ___ _(__)
```

### result

```rbs
class Object < BasicObject
  def _: [X] (X x) -> X
  def __: -> :arg
  def ___: [X] (X x) -> X
  def underscore_arg: -> :arg
  def underscore_nested: -> :arg
end
```

## Infer arg type from one call

### update

```ruby
def foo(x) = nil
foo(1)
```

### result

```rbs
class Object < BasicObject
  def foo: (Integer x) -> nil
end
```

## Infer union type from multiple calls

### update

```ruby
def foo(x) = nil
foo(1)
foo("hello")
```

### result

```rbs
class Object < BasicObject
  def foo: ((Integer | String) x) -> nil
end
```

## Infer multiple arg types

### update

```ruby
def add(a, b) = a
add(1, "hello")
```

### result

```rbs
class Object < BasicObject
  def add: [A] (A a, String b) -> A
end
```

## Use untyped when there is no call

### update

```ruby
def foo(x) = nil
```

### result

```rbs
class Object < BasicObject
  def foo: (untyped x) -> nil
end
```

## Infer arg type from class method call

```yaml
known_issue: true
```

### update

```ruby
def foo(n) = nil

class Foo
  def bar
    foo(1)
  end
end
```

### result

```rbs
class Foo
  def bar: -> nil
end

class Object < BasicObject
  def foo: (Integer n) -> nil
end
```

## Arg type for empty method

### update

```ruby
def foo(x)
end

foo(1)
```

### result

```rbs
class Object < BasicObject
  def foo: (Integer x) -> nil
end
```

## Infer arg types for multiple methods

### update

```ruby
def add(a, b) = a

def sub(a, b) = b

add(1, 2)
sub("x", "y")
```

### result

```rbs
class Object < BasicObject
  def add: [A] (A a, Integer b) -> A
  def sub: [B] (String a, B b) -> B
end
```

## Infer keyword argument as positional hash

### update

```ruby
def foo(x) = nil

foo(a: 1)
```

### result

```rbs
class Object < BasicObject
  def foo: ({ a: Integer } x) -> nil
end
```

## Optional default can reference previous parameter

### update

```ruby
def foo(a, b, x = 1, y = x)
end

foo(:a, :b, :x)
```

### result

```rbs
class Object < BasicObject
  def foo: (Symbol a, Symbol b, ?(Integer | Symbol) x, ?(Integer | Symbol) y) -> nil
end
```

## Merge multiple call sites into rest parameter

### update

```ruby
def foo(a, b, *rest) = rest

foo(:a, :b, :x)
foo(:a, :b, :y, :z)
```

### result

```rbs
class Object < BasicObject
  def foo: (Symbol a, Symbol b, *Symbol rest) -> Array[Symbol]
end
```

## Keep required parameter after rest separate

### update

```ruby
def foo(a, b, *rest, x, y)
end

foo(:a, :b, :r1, :r2, :r3, :x, :y)
```

### result

```rbs
class Object < BasicObject
  def foo: (Symbol a, Symbol b, *Symbol rest, Symbol x, Symbol y) -> nil
end
```

## Destructure required positional parameter

```yaml
known_issue: true
```

### update

```ruby
def check(z, (x, y))
  [z, y, x]
end

check(1, [1, "str"])
```

### result

```rbs
class Object < BasicObject
  def check: [Z] (Z z, [Integer, String]) -> [Z, String, Integer]
end
```

## Destructure binds inner names in order

```yaml
known_issue: true
```

### update

```ruby
def two(z, (x, y))
  [x, y]
end

two(1, [1, 2.0])
```

### result

```rbs
class Object < BasicObject
  def two: (Integer z, [Integer, Float]) -> [Integer, Float]
end
```

## Splat of a known tuple distributes to positionals

### update

```ruby
def take(a, b, c)
  nil
end

take(*[1, "s"], :x)
```

### result

```rbs
class Object < BasicObject
  def take: (Integer a, String b, Symbol c) -> nil
end
```

## Heterogeneous array argument keeps tuple shape

### update

```ruby
def pair(a) = nil

pair([1, "str"])
```

### result

```rbs
class Object < BasicObject
  def pair: ([Integer, String] a) -> nil
end
```

## Same-length array arguments merge element-wise

### update

```ruby
def pick(a) = nil

pick([1, "x"])
pick([2, :y])
```

### result

```rbs
class Object < BasicObject
  def pick: ([Integer, String | Symbol] a) -> nil
end
```

## Homogeneous array argument widens to Array

### update

```ruby
def nums(a) = nil

nums([1, 2, 3])
```

### result

```rbs
class Object < BasicObject
  def nums: (Array[Integer] a) -> nil
end
```

## Different-length array arguments fall back to Array

### update

```ruby
def vals(a) = nil

vals([1, "str"])
vals([1, 2, 3])
```

### result

```rbs
class Object < BasicObject
  def vals: (Array[Integer | String] a) -> nil
end
```

## Nested destructured parameters bind the last name

### update

```ruby
def combine(_prefix, (_a, (_b, _c)), (_d, *_e, f)) = f
combine(:p, [1, [2, 3]], [4, 5, 6])
```

### result

```rbs
class Object < BasicObject
  def combine: (Symbol _prefix, [Integer, Array[Integer]], Array[Integer]) -> 6
end
```

## A rest parameter keeps Array through a filtering block

```ruby
class RestParameterFilter
  def rejected(*keys)
    keys.reject { |key| key }
  end
end
```

### result

```rbs
class RestParameterFilter
  def rejected: (*untyped keys) -> Array[untyped]
end
```

## A tuple argument with an unknown element keeps the declared return

```ruby
module TupleJoinHelper
  def self.joined(parts)
    parts.join(" ")
  end
end

class TupleJoinCaller
  def run(value)
    parts = ["a"]
    parts << value.name
    TupleJoinHelper.joined(parts)
  end
end
```

### result

```rbs
class TupleJoinCaller
  def run: (untyped value) -> String
end

module TupleJoinHelper
  def self.joined: ([String, untyped] parts) -> String
end
```

## A method without callers still passes its other arguments

```ruby
module Pair
  def self.second(_first, second) = second
end

class PairCaller
  def run(value) = Pair.second(value, 1)
end
```

### result

```rbs
module Pair
  def self.second: [S] (untyped _first, S second) -> S
end

class PairCaller
  def run: (untyped value) -> 1
end
```

## All parameter kinds keep their signature order

### update

```ruby
class Foo
  def run(a, b = 1, *rest, c:, d: 2, **opts, &blk) = nil
end
```

### result

```rbs
class Foo
  def run: (untyped a, ?Integer b, *untyped rest, c: untyped, ?d: Integer, **untyped opts) ?{ (?) -> untyped } -> nil
end
```

## Method object argument keeps the Method parameter type

### update

```ruby
class Caller
  def invoke(callable) = callable.call(1)
  def run = invoke(1.method(:+))
end
```

### result

```rbs
class Caller
  def invoke: (Method callable) -> Integer
  def run: -> Integer
end
```

## Splat of a tuple spreads into generic parameters

### update

```ruby
class Pair
  def first = take(*pair)
  def pair = [1, "a"]
  def take(a, b) = a
end
```

### result

```rbs
class Pair
  def first: -> Integer
  def pair: -> [1, "a"]
  def take: [A] (A a, String b) -> A
end
```

## Call inside an argument appended to a String is a call site

### update

```ruby
class Label
  def render
    text = +""
    text << width("x").to_s
    text
  end

  def width(part) = part.size
end
```

### result

```rbs
class Label
  def render: -> String
  def width: (String part) -> Integer
end
```
