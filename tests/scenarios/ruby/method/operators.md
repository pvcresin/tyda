# Ruby / Method / Operators

## Operator method definition

### update

```ruby
class A
  def +(other)
    42
  end
  def -(other)
    42
  end
  def *(other)
    42
  end
end
```

### result

```rbs
class A
  def +: (untyped other) -> 42
  def -: (untyped other) -> 42
  def *: (untyped other) -> 42
end
```

## Arithmetic with integer addition

### update

```ruby
def foo
  a = 1 + 2
  a
end
```

### result

```rbs
class Object < BasicObject
  def foo: -> Integer
end
```

## Multiple arithmetic operations

### update

```ruby
def arith
  a = 1 - 2
  b = 3 * 4
  c = 10 / 2
  d = 10 % 3
  e = 2 ** 8
  [a, b, c, d, e]
end
```

### result

```rbs
class Object < BasicObject
  def arith: -> [Integer, Integer, Integer, Integer, Numeric]
end
```

## Comparison operator ==

### update

```ruby
def compare(a, b) = a == b
compare(1, 2)
```

### result

```rbs
class Object < BasicObject
  def compare: (Integer a, Integer b) -> bool
end
```

## Comparison operators

### update

```ruby
def comparisons
  a = 1 < 2
  b = 1 > 2
  c = 1 <= 2
  d = 1 >= 2
  e = 1 <=> 2
  a
end
```

### result

```rbs
class Object < BasicObject
  def comparisons: -> bool
end
```

## String concatenation

### update

```ruby
def string_concat = "hello" + " world"
```

### result

```rbs
class Object < BasicObject
  def string_concat: -> String
end
```

## Not equal operator

### update

```ruby
def not_equal = 1 != 2
```

### result

```rbs
class Object < BasicObject
  def not_equal: -> bool
end
```

## Case equality operator

### update

```ruby
def case_eq = /hello/ === "hello world"
```

### result

```rbs
class Object < BasicObject
  def case_eq: -> bool
end
```

## Bitwise operators

### update

```ruby
def bitwise
  a = 0xFF & 0x0F
  b = 0xF0 | 0x0F
  c = 0xFF ^ 0x0F
  [a, b, c]
end
```

### result

```rbs
class Object < BasicObject
  def bitwise: -> [Integer, Integer, Integer]
end
```

## Shift operators

### update

```ruby
def shift_ops
  a = 1 << 8
  b = 256 >> 4
  [a, b]
end
```

### result

```rbs
class Object < BasicObject
  def shift_ops: -> [Integer, Integer]
end
```

## Unary not operator

### update

```ruby
def unary_ops
  a = !true
  b = -1
  a
end
```

### result

```rbs
class Object < BasicObject
  def unary_ops: -> false
end
```

## Unary minus

### update

```ruby
def negate
  a = 1
  -a
end
```

### result

```rbs
class Object < BasicObject
  def negate: -> Integer
end
```

## Bitwise not operator

### update

```ruby
def bit_not = ~0xFF
```

### result

```rbs
class Object < BasicObject
  def bit_not: -> Integer
end
```

## Index access

### update

```ruby
def index_test
  arr = [1, 2, 3]
  arr[0]
end
```

### result

```rbs
class Object < BasicObject
  def index_test: -> 1
end
```

## Array << operator

### update

```ruby
def shift_test
  arr = [1, 2, 3]
  arr << 4
end
```

### result

```rbs
class Object < BasicObject
  def shift_test: -> [1, 2, 3, 4]
end
```

## Define arithmetic operator methods

### update

```ruby
class Vector
  def initialize(x, y)
    @x = x
    @y = y
  end

  def +(other)
    Vector.new(@x, @y)
  end

  def -(other)
    Vector.new(@x, @y)
  end

  def %(other)
    0
  end
end
Vector.new(1, 2)
```

### result

```rbs
class Vector
  def initialize: (Integer x, Integer y) -> void
  def +: (untyped other) -> Vector
  def -: (untyped other) -> Vector
  def %: (untyped other) -> 0
end
```

## Define equality operator methods

### update

```ruby
class Value
  def ==(other)
    true
  end

  def !=(other)
    false
  end

  def ===(other)
    true
  end
end
```

### result

```rbs
class Value
  def ==: (untyped other) -> true
  def !=: (untyped other) -> false
  def ===: (untyped other) -> true
end
```

## Define ordering operator methods

### update

```ruby
class Value
  def <=>(other)
    0
  end

  def <(other)
    true
  end

  def >(other)
    false
  end

  def <=(other)
    true
  end

  def >=(other)
    false
  end
end
```

### result

```rbs
class Value
  def <=>: (untyped other) -> 0
  def <: (untyped other) -> true
  def >: (untyped other) -> false
  def <=: (untyped other) -> true
  def >=: (untyped other) -> false
end
```

## Define index and shift operator methods

### update

```ruby
class Vector
  def initialize(x, y)
    @x = x
    @y = y
  end

  def [](index)
    @x
  end

  def []=(index, value)
    @x = value
  end

  def <<(item)
    self
  end

  def >>(amount)
    self
  end
end
Vector.new(1, 2)
```

### result

```rbs
class Vector
  def initialize: (Integer x, Integer y) -> void
  def []: (untyped index) -> untyped
  def []=: (untyped index, untyped value) -> untyped
  def <<: (untyped item) -> Vector
  def >>: (untyped amount) -> Vector
end
```

## Define bitwise and unary operator methods

### update

```ruby
class Vector
  def &(other)
    self
  end

  def |(other)
    self
  end

  def ^(other)
    self
  end

  def ~
    self
  end

  def -@
    self
  end

  def +@
    self
  end
end
```

### result

```rbs
class Vector
  def &: (untyped other) -> Vector
  def |: (untyped other) -> Vector
  def ^: (untyped other) -> Vector
  def ~: -> Vector
  def -@: -> Vector
  def +@: -> Vector
end
```

## An optional receiver picks an operator overload without its argument

### update

```ruby
class Stamp
  def shifted(flag) = (flag ? Time.now : nil) - 3600

  def elapsed(flag) = (flag ? Time.now : nil) - Time.now
end
```

### result

```rbs
class Stamp
  def shifted: (untyped flag) -> Time
  def elapsed: (untyped flag) -> Float
end
```

## An index read that may return nil keeps nil on an optional receiver

### update

```ruby
class Capture
  def tag(text)
    text =~ /(?<tag>a)/
    $~[:tag]
  end
end
```

### result

```rbs
class Capture
  def tag: (untyped text) -> String?
end
```

## An index read on an array of unknown elements stays unknown

### update

```ruby
class Pairs
  def first_op(item)
    if item.is_a?(Array)
      item[0].to_s
    end
  end
end
```

### result

```rbs
class Pairs
  def first_op: (untyped item) -> untyped
end
```

## Float minus an untyped instance variable stays untyped

### update

```ruby
class Timer
  def initialize(start)
    @start = start
  end

  def elapsed = Process.clock_gettime(Process::CLOCK_MONOTONIC) - @start
  def offset = 1.5 - @start
end
```

### result

```rbs
class Timer
  def initialize: (untyped start) -> void
  def elapsed: -> untyped
  def offset: -> untyped
end
```

## Arithmetic with a nilable argument uses the overload of the value

### update

```ruby
class Limits
  SMALL = Rational(1, 10**12)
  MAX = 60 - Rational(1, 10**12)

  def offset(flag) = 60 - (flag ? 1.5 : nil)
  def ratio(value) = Rational(1, value)
end
```

### result

```rbs
class Limits
  SMALL: Rational?
  MAX: Rational

  def offset: (untyped flag) -> Float
  def ratio: (untyped value) -> Rational
end
```

## Comparable clamp with a range returns the receiver type

### update

```ruby
class Jitter
  LIMIT = 0.0..1.0
  def literal = 0.5.clamp(0.0..1.0)
  def constant = 0.5.clamp(LIMIT)
end
```

### result

```rbs
class Jitter
  LIMIT: Range[Float]

  def literal: -> Float
  def constant: -> Float
end
```

## A nilable argument that only some overloads take reads the overload of the value

### update

```ruby
require "date"

class Span
  def initialize(from, to)
    @from = from
    @to = to
  end

  def from = @from
  def to = @to
  def days = to - from
end

Span.new(Date.today, Date.today)
Span.new(nil, Date.today)
```

### result

```rbs
class Span
  def initialize: (Date? from, Date to) -> void
  def from: -> Date?
  def to: -> Date
  def days: -> Rational
end
```

## A union argument picks an overload for each member

### update

```ruby
require "date"

class Mixed
  def date_or_days(flag) = Date.today - (flag ? 1 : Date.today)
  def scaled(flag) = 3 * (flag ? 1 : 2.0)
  def scaled_or_error(flag) = 3 * (flag ? 1 : "a")
end
```

### result

```rbs
class Mixed
  def date_or_days: (untyped flag) -> (Date | Rational)
  def scaled: (untyped flag) -> (Integer | Float)
  def scaled_or_error: (untyped flag) -> Integer
end
```

## An instance variable receiver picks the operator overload by argument

### update

```ruby
require "date"

class Calendar
  def initialize
    @from = Date.civil(2020, 1, 1)
    @to = Date.civil(2020, 2, 1)
  end

  def days = @to - @from
  def shifted = @to - 1
end
```

### result

```rbs
class Calendar
  def initialize: -> void
  def days: -> Rational
  def shifted: -> Date
end
```

## An instance variable receiver picks the numeric overload by argument

### update

```ruby
class Gauge
  def initialize
    @level = 0
  end

  def scaled = @level * 256
  def ratio = @level * 0.5
end
```

### result

```rbs
class Gauge
  def initialize: -> void
  def scaled: -> Integer
  def ratio: -> Float
end
```

## An indexed instance variable read waits for elements written later

### update

```ruby
class Ticks
  def initialize
    @log = [0] * 11
  end

  def tick(clock)
    previous = @log[0]
    @log[0] = clock.now
    previous + 1
  end
end
```

### result

```rbs
class Ticks
  def initialize: -> void
  def tick: (untyped clock) -> untyped
end
```
