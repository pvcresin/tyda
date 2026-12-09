# Known Issues / RBS Inline Generics and Mixins

## include with #[] type arguments

### update

```ruby
class TodoList
  include Enumerable #[String]

  # @rbs () { (String) -> void } -> void
  def each(&block)
    @items.each(&block)
  end

  def firsty = first
end
```

### result

```rbs
class TodoList
  include Enumerable[String]

  def each: { (String) -> void } -> void
  def firsty: -> String?
end
```

## include with two #[] type arguments

### update

```rbs
module Bar2[A, B]
end
```

```ruby
class Foo
  include Bar2 #[Integer, String]
end
```

### result

```rbs
class Foo
  include Bar2[Integer, String]
end
```

## extend with #[] type arguments

### update

```ruby
class Doc
  extend Enumerable #[String]
end
```

### result

```rbs
class Doc
  extend Enumerable[String]
end
```

## Superclass #[] type arguments

### update

```ruby
class StringArray < Array #[String]
  def head = first
end
```

### result

```rbs
class StringArray < Array[String]
  def head: -> String?
end
```

## module-self declares the module self type

### update

```ruby
# @rbs module-self: _Each[String]
module Enumerable2
end
```

### result

```rbs
module Enumerable2 : _Each[String]
end
```

## Several module-self annotations

### update

```ruby
# @rbs module-self: _Each[String]
# @rbs module-self: Comparable
module StringCollection
end
```

### result

```rbs
module StringCollection : _Each[String], Comparable
end
```

## module-self resolves calls on self

### update

```ruby
class Base
  def name = "n"
end
# @rbs module-self: Base
module Greets
  def hello = name
end
```

### result

```rbs
class Base
  def name: -> "n"
end

module Greets : Base
  def hello: -> "n"
end
```
