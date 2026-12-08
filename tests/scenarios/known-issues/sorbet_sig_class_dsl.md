# Known Issues / Sorbet Class DSL

## requires_ancestor becomes the module self type

### update

`sorbet/config`

```ruby
.
```

```ruby
module Greeter
  extend T::Sig
  extend T::Helpers
  requires_ancestor { Person }
  def nm = name
end
class Person
  extend T::Sig
  sig { returns(String) }
  def name = "x"
end
```

### result

```rbs
module Greeter : Person
  extend T::Sig
  extend T::Helpers

  def nm: -> String
end

class Person
  extend T::Sig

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
  extend T::Helpers
  module ClassMethods
    extend T::Sig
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
  extend T::Helpers
end

module Plugin::ClassMethods
  extend T::Sig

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
  extend T::Sig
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
  extend T::Sig

  def make: -> untyped
end

class Use
  def a: -> Widget
end

class Widget
  extend Factory
end
```
