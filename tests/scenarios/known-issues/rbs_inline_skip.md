# Known Issues / RBS Inline Skip

## @rbs skip drops the method

### update

```ruby
class C
  # @rbs skip
  def debug_internal = 1

  def keep = 2
end
```

### result

```rbs
class C
  def keep: -> 2
end
```

## @rbs skip drops the class

### update

```ruby
# @rbs skip
class Skipped
  def a = 1
end
class Kept
end
```

### result

```rbs
class Kept
end
```

## @rbs skip drops the constant

### update

```ruby
# @rbs skip
SKIP = 123
KEEP = 1
```

### result

```rbs
KEEP: 1
```

## @rbs skip drops the include

### update

```ruby
module Foo
end
class Bar
  # @rbs skip
  include Foo
end
```

### result

```rbs
class Bar
end

module Foo
end
```

## @rbs skip drops the attribute

### update

```ruby
class Bar
  # @rbs skip
  attr_reader :name
end
```

### result

```rbs
class Bar
end
```
