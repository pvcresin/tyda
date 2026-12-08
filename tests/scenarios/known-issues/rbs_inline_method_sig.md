# Known Issues / RBS Inline Method Signatures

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
