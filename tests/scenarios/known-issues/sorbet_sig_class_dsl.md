# Known Issues / Sorbet Class DSL

## requires_ancestor becomes the module self type

### update

`sorbet/config`

```ruby
.
```

```ruby
module Greeter
  requires_ancestor { Person }
  def nm = name
end
class Person
  sig { returns(String) }
  def name = "x"
end
```

### result

```rbs
module Greeter : Person
  def nm: -> String
end

class Person
  def name: -> String
end
```

## mixes_in_class_methods extends the includer

### update

`sorbet/config`

```ruby
.
```

```ruby
module Plugin
  module ClassMethods
    sig { returns(String) }
    def plugin_name = "p"
  end
  mixes_in_class_methods(ClassMethods)
end
class Host
  include Plugin
end
```

### result

```rbs
class Host
  include Plugin
  extend Plugin::ClassMethods
end

module Plugin
end

module Plugin::ClassMethods
  def plugin_name: -> String
end
```

## has_attached_class! module method does not return the module type

### update

`sorbet/config`

```ruby
.
```

```ruby
module Factory
  extend T::Generic
  has_attached_class!
  sig { returns(T.attached_class) }
  def make = T.unsafe(nil)
end
class Widget
  extend Factory
end
class Use
  def a = Widget.make
end
```

### result

```rbs
module Factory
  def make: -> untyped
end

class Use
  def a: -> Widget
end

class Widget
  extend Factory
end
```

## Sorbet runtime modules are not emitted

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  extend T::Sig
  extend T::Helpers

  sig { returns(Integer) }
  def one = 1
end
```

### result

```rbs
class A
  def one: -> Integer
end
```
