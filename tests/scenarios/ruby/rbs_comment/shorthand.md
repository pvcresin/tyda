# Ruby / RBS Comment / Shorthand

## Type annotation for args and return

### update

```ruby
#: (String) -> Integer
def foo(x) = x.to_i
```

### result

```rbs
class Object < BasicObject
  def foo: (String x) -> Integer
end
```

## @rbs method type comment

### update

```ruby
# @rbs (String) -> Integer
def parse_count(value) = value.to_i
```

### result

```rbs
class Object < BasicObject
  def parse_count: (String value) -> Integer
end
```

## @rbs method type overload

### update

```ruby
# @rbs (Integer) -> String | (String) -> Integer
def flip(value) = value.is_a?(Integer) ? value.to_s : value.to_i
```

### result

```rbs
class Object < BasicObject
  def flip: (Integer value) -> String
          | (String value) -> Integer
end
```

## @rbs method type overload across comment lines

### update

```ruby
# @rbs (String) -> String
# @rbs (Integer) -> Integer | (Symbol) -> Symbol
def pick_value(value) = value
```

### result

```rbs
class Object < BasicObject
  def pick_value: (String value) -> String
                | (Integer value) -> Integer
                | (Symbol value) -> Symbol
end
```

## @rbs method type block overload

### update

```ruby
class InlineBlockOverload
  # @rbs () -> Enumerator[String, Array[Integer]]
  # @rbs () { (String) -> Integer } -> Array[Integer]
  def values(&block)
    if block
      [block.call("x")]
    else
      [].each
    end
  end
end
```

### result

```rbs
class InlineBlockOverload
  def values: -> Enumerator[String, Array[Integer]]
            | { (String) -> Integer } -> Array[Integer]
end
```

## @rbs method type overload with alias

```yaml
known_issue: true
```

### update

```rbs
type inline_label = String
```

```ruby
class InlineAliasOverload
  # @rbs (Integer) -> Integer | (inline_label) -> Symbol
  def cast(value)
    value.is_a?(String) ? :label : value
  end
end

def inline_alias_overload_string
  InlineAliasOverload.new.cast("name")
end

def inline_alias_overload_integer
  InlineAliasOverload.new.cast(1)
end
```

### result

```rbs
class InlineAliasOverload
  def cast: (Integer value) -> Integer
          | (inline_label value) -> Symbol
end

class Object < BasicObject
  def inline_alias_overload_string: -> Symbol
  def inline_alias_overload_integer: -> Integer
end
```

## @rbs return annotation

### update

```ruby
# @rbs return: String
def annotated_return(value)
  value
end
```

### result

```rbs
class Object < BasicObject
  def annotated_return: (untyped value) -> String
end
```

## @rbs parameter annotations

### update

```ruby
# @rbs name: String
# @rbs count: Integer
# @rbs return: String
def inline_param_label(name, count:) = "#{name}: #{count}"
```

### result

```rbs
class Object < BasicObject
  def inline_param_label: (String name, count: Integer) -> String
end
```

## @rbs block annotation with trailing return

### update

```ruby
class InlineBlock
  # @rbs &block: (String) -> Integer
  def each_name(&block) #: void
    block.call("x")
  end
end
```

### result

```rbs
class InlineBlock
  def each_name: { (String) -> Integer } -> void
end
```

## Type annotation for multiple args

### update

```ruby
#: (String, Integer) -> bool
def bar(name, age) = true
```

### result

```rbs
class Object < BasicObject
  def bar: (String name, Integer age) -> bool
end
```

## Type annotation with no args

### update

```ruby
#: () -> String
def greeting = "hello"
```

### result

```rbs
class Object < BasicObject
  def greeting: -> String
end
```

## Type annotation with void return

### update

```ruby
#: (String) -> void
def puts_name(name) = puts(name)
```

### result

```rbs
class Object < BasicObject
  def puts_name: (String name) -> void
end
```

## Type annotation inside class

### update

```ruby
class User
  #: (String) -> String
  def greet(name) = "Hello, #{name}"
end
```

### result

```rbs
class User
  def greet: (String name) -> String
end
```

## Array and Hash type annotation

### update

```ruby
#: (Array) -> Hash
def convert(list) = {}
```

### result

```rbs
class Object < BasicObject
  def convert: (Array[untyped] list) -> Hash[untyped, untyped]
end
```

## Named parameter form

### update

```ruby
#: (String name, Integer age) -> bool
def check(name, age) = true
```

### result

```rbs
class Object < BasicObject
  def check: (String name, Integer age) -> bool
end
```

## Union type

### update

```ruby
#: (String | Integer) -> bool
def accept_either(x) = true
```

### result

```rbs
class Object < BasicObject
  def accept_either: ((Integer | String) x) -> bool
end
```

## Generic type Array[Integer]

### update

```ruby
#: (Array[Integer]) -> Integer
def sum(nums) = 0
```

### result

```rbs
class Object < BasicObject
  def sum: (Array[Integer] nums) -> Integer
end
```

## Optional type with nil

### update

```ruby
#: (String?) -> void
def maybe_print(s)
end
```

### result

```rbs
class Object < BasicObject
  def maybe_print: (String? s) -> void
end
```

## Complex return type Array[String]

### update

```ruby
#: () -> Array[String]
def names = []
```

### result

```rbs
class Object < BasicObject
  def names: -> Array[String]
end
```

## Hash type annotation with type params

### update

```ruby
#: (Hash[Symbol, String]) -> void
def process_options(opts)
end
```

### result

```rbs
class Object < BasicObject
  def process_options: (Hash[Symbol, String] opts) -> void
end
```

## Record return type

### update

```ruby
#: () -> { name: String, age: Integer }
def person_record = { name: "Alice", age: 30 }
```

### result

```rbs
class Object < BasicObject
  def person_record: -> { name: String, age: Integer }
end
```

## nil return type

### update

```ruby
#: () -> nil
def return_nil
end
```

### result

```rbs
class Object < BasicObject
  def return_nil: -> nil
end
```

## untyped type

### update

```ruby
#: (untyped) -> untyped
def pass_through(x) = x
```

### result

```rbs
class Object < BasicObject
  def pass_through: (untyped x) -> untyped
end
```

## Union type with three or more members

### update

```ruby
#: (String | Integer | Symbol) -> bool
def accept_many(x) = true
```

### result

```rbs
class Object < BasicObject
  def accept_many: ((Integer | String | Symbol) x) -> bool
end
```

## Nested generic type

### update

```ruby
#: (Array[Array[Integer]]) -> Integer
def deep_sum(matrix) = 0
```

### result

```rbs
class Object < BasicObject
  def deep_sum: (Array[Array[Integer]] matrix) -> Integer
end
```

## Hash[String, Array[Integer]] type

### update

```ruby
#: (Hash[String, Array[Integer]]) -> void
def process_grouped(data)
end
```

### result

```rbs
class Object < BasicObject
  def process_grouped: (Hash[String, Array[Integer]] data) -> void
end
```

## Generic class declaration with #[Elem] comment

### update

`sorbet/config`

```ruby
.
```

```ruby
class MyList #[Elem]
  def first = nil
end
```

### result

```rbs
class MyList[Elem]
  def first: -> nil
end
```

## A nested unknown argument keeps overload returns open

### update

```ruby
class ArrayOverloadChoice
  #: (Array[String]) -> String
  #: (Array[Integer]) -> Integer
  def self.pick(values) = values

  #: (Array[String]) -> Integer
  #: (Array[Integer]) -> Integer
  def self.count(values) = values.size
end

class ArrayOverloadCaller
  #: -> Array[untyped]
  def unknown_values = []

  def disagreeing = ArrayOverloadChoice.pick(unknown_values)
  def agreeing = ArrayOverloadChoice.count(unknown_values)
  def known = ArrayOverloadChoice.pick([1])
end
```

### result

```rbs
class ArrayOverloadCaller
  def unknown_values: -> Array[untyped]
  def disagreeing: -> untyped
  def agreeing: -> Integer
  def known: -> Integer
end

class ArrayOverloadChoice
  def self.pick: (Array[String] values) -> String
               | (Array[Integer] values) -> Integer
  def self.count: (Array[String] values) -> Integer
                | (Array[Integer] values) -> Integer
end
```

## A method type parameter in a #: comment

### update

```ruby
class Ident
  #: [T] (T x) -> T
  def id(x) = x
end

class IdentUser
  def symbol = Ident.new.id(:s)
end
```

### result

```rbs
class Ident
  def id: [T] (T x) -> T
end

class IdentUser
  def symbol: -> :s
end
```

## A union bound in a #: comment

### update

```ruby
class Bounded
  #: [T < Integer | String] (T x) -> T
  def keep(x) = x
end
```

### result

```rbs
class Bounded
  def keep: [T < Integer | String] (T x) -> T
end
```

## A class type parameter from @rbs generic

### update

```ruby
# @rbs generic T
class Box
  #: (T) -> void
  def initialize(value) = @value = value

  #: -> T
  def get = @value
end
```

### result

```rbs
class Box[T]
  def initialize: (T value) -> void
  def get: -> T
end
```

## A class type parameter bound from @rbs generic

### update

```ruby
# @rbs generic T < Numeric
class NumBox
  #: -> T
  def get = nil
end
```

### result

```rbs
class NumBox[T < Numeric]
  def get: -> T
end
```

## A class type parameter from @rbs generic binds through a typed receiver

### update

```ruby
# @rbs generic T
class Holder
  #: -> T
  def get = nil
end

class HolderSource
  #: -> Holder[Integer]
  def holder = Holder.new
end

class HolderUser
  def value = HolderSource.new.holder.get
end
```

### result

```rbs
class Holder[T]
  def get: -> T
end

class HolderSource
  def holder: -> Holder[Integer]
end

class HolderUser
  def value: -> Integer
end
```

## A class type parameter from @rbs generic binds through new in another file

### update

```ruby
# @rbs generic E
class Box
  #: (E) -> void
  def initialize(v)
    @v = v
  end

  #: -> E
  def get = @v
end
```

```ruby
class BoxUser
  def value = Box.new(1).get
end
```

### result

```rbs
class BoxUser
  def value: -> Integer
end
```

## An interface embedded with @rbs!

### update

```ruby
class Greeter
  # @rbs!
  #   interface _Named
  #     def name: () -> String
  #   end

  #: (_Named x) -> String
  def greet(x) = x.name
end
```

### result

```rbs
class Greeter
  interface _Named
    def name: () -> String
  end

  def greet: (_Named x) -> String
end
```

## A short type name in an inline RBS annotation resolves in the enclosing class

### update

```ruby
class Lookup
  # @rbs!
  #   interface _Named
  #     def name: () -> String
  #   end

  #: -> _Named
  def named = raise

  def label = named.name
end
```

### result

```rbs
class Lookup
  interface _Named
    def name: () -> String
  end

  def named: -> _Named
  def label: -> String
end
```

## A short class name in an inline RBS annotation resolves in the enclosing class

### update

```ruby
class Shelf
  class Book
    def title = "t"
  end

  #: (Book book) -> Book
  def keep(book) = book

  # @rbs book: Book
  def title_of(book) = book.title

  def first_title = keep(Book.new).title
end
```

### result

```rbs
class Shelf
  def keep: (Book book) -> Book
  def title_of: (Book book) -> "t"
  def first_title: -> "t"
end

class Shelf::Book
  def title: -> "t"
end
```

## rdoc directives are not type annotations

### update

```ruby
class H
  def perform(x) #:nodoc:
    x
  end
  def each_item #:yield: item
    yield 1
  end
  def name(override=nil) #:nodoc:
    override
  end
end
```

### result

```rbs
class H
  def perform: [X] (X x) -> X
  def each_item: [R] { (Integer) -> R } -> R
  def name: (?nil override) -> nil
end
```

## Inline type alias is declared

```yaml
known_issue: true
```

### update

```ruby
class Box
  # @rbs type size = Integer | Float

  #: () -> size
  def s = 1
end
```

### result

```rbs
class Box
  type size = Integer | Float

  def s: -> size
end
```

## Multi-line inline type alias is declared

### update

```ruby
class Font
  #: type width = (
  #|   Integer |
  #|   Float
  #| )

  def calc
    @calc ||= 1 #: width
  end
end
```

### result

```rbs
class Font
  type width = (Integer | Float)

  def calc: -> width
end
```

## Short names in an inline signature are fully qualified

### update

```ruby
module Pdf
  class Reader
    class Point
    end
    class Receiver
      #: (Point) -> Point
      def rotate(pt) = pt
    end
  end
end
```

### result

```rbs
module Pdf
end

class Pdf::Reader
end

class Pdf::Reader::Point
end

class Pdf::Reader::Receiver
  def rotate: (Pdf::Reader::Point pt) -> Pdf::Reader::Point
end
```
