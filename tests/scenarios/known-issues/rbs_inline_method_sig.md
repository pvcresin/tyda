# Known Issues / RBS Inline Method Signatures

## An @rbs method type without parentheses

### update

```ruby
class C
  # @rbs -> untyped
  def foo = 1
end
```

### result

```rbs
class C
  def foo: -> untyped
end
```

## A block self binding in a #: signature is kept

### update

```ruby
class C
  #: (name: String, ?age: Integer) { (String) [self: Integer] -> void } -> void
  def f(name:, age: 0, &b) = nil
end
```

### result

```rbs
class C
  def f: (name: String, ?age: Integer) { (String) [self: Integer] -> void } -> void
end
```

## An instance return type in a class method is kept

### update

```ruby
class Pa
  #: () -> instance
  def self.build = new
end
```

### result

```rbs
class Pa
  def self.build: -> instance
end
```

## RBS annotations from @rbs %a are kept

### update

```ruby
class C
  # @rbs %a{pure}
  # @rbs return: String?
  def f()
  end
end
```

### result

```rbs
class C
  %a{pure}
  def f: -> String?
end
```

## @rbs ... takes the super method type

### update

```ruby
class P
  #: (Integer) -> String
  def foo(x) = x.to_s
end
class C < P
  # @rbs ...
  def foo(x) = nil
end
```

### result

```rbs
class C < P
  def foo: (Integer x) -> String
end

class P
  def foo: (Integer x) -> String
end
```

## @rbs overload with ... adds the super method type

### update

```ruby
class P
  #: (Integer) -> String
  def bar(x) = x.to_s
end
class C < P
  # @rbs (Float) -> Float | ...
  def bar(x) = x
end
```

### result

```rbs
class C < P
  def bar: (Float x) -> Float
         | (Integer x) -> String
end

class P
  def bar: (Integer x) -> String
end
```

## #: ... takes the super method type

### update

```ruby
class P
  #: () -> String
  def foo = "a"
end
class C < P
  #: ...
  def foo = nil
end
```

### result

```rbs
class C < P
  def foo: -> String
end

class P
  def foo: -> String
end
```

## #: overload followed by #: ... adds the super method type

### update

```ruby
class P
  #: () -> String
  def bar = "s"
end
class C < P
  #: () -> void
  #: ...
  def bar = nil
end
```

### result

```rbs
class C < P
  def bar: -> void
         | -> String
end

class P
  def bar: -> String
end
```

## @rbs override takes the super method type

### update

```ruby
class P
  #: (Integer) -> String
  def length(x) = x.to_s
end
class C < P
  # @rbs override
  def length(x) = nil
end
```

### result

```rbs
class C < P
  def length: (Integer x) -> String
end

class P
  def length: (Integer x) -> String
end
```

## @rbs override of a core method takes the RBS type

### update

```ruby
class Foo < String
  # @rbs override
  def length = 1
end
```

### result

```rbs
class Foo < String
  def length: -> Integer
end
```

## module_function keeps the inline parameter type on the singleton method

### update

```ruby
module M
  module_function

  #: (Integer) -> String
  def h(x) = x.to_s
end
```

### result

```rbs
module M
  def h: (Integer x) -> String
  def self.h: (Integer x) -> String
end
```
