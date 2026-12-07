# Known Issues / RBS Inline Instance Variables

## @rbs @ivar declarations type the readers

### update

```ruby
class Person
  # @rbs @name: String
  # @rbs @age: Integer? -- how old

  def name = @name
  def age = @age
end
```

### result

```rbs
class Person
  @name: String
  @age: Integer?

  def name: -> String
  def age: -> Integer?
end
```

## @rbs @ivar declaration with a multi-line description

### update

```ruby
class Person
  # @rbs @age: Integer? --
  #   how old is the person?
  #   `nil` means it's unspecified.

  def age = @age
end
```

### result

```rbs
class Person
  @age: Integer?

  def age: -> Integer?
end
```

## @rbs @ivar declaration in a module

### update

```ruby
module Mixin
  # @rbs @val: String

  def val = @val
end
```

### result

```rbs
module Mixin
  @val: String

  def val: -> String
end
```

## @rbs @ivar declaration types an attr_reader

### update

```ruby
class P
  # @rbs @name: String

  attr_reader :name
end
```

### result

```rbs
class P
  @name: String

  def name: -> String
end
```

## @rbs self.@ivar declares a class instance variable

### update

```ruby
class Reg
  # @rbs self.@count: Integer

  def self.count = @count
end
```

### result

```rbs
class Reg
  self.@count: Integer

  def self.count: -> Integer
end
```

## One-line @rbs! self.@ivar in class << self

### update

```ruby
class Reg
  class << self
    # @rbs! self.@name: String
    def name2 = @name
  end
end
```

### result

```rbs
class Reg
  self.@name: String

  def self.name2: -> String
end
```

## An attribute type also types the instance variable

### update

```ruby
class P
  attr_accessor :tags #: Array[String]

  def first_tag = @tags.first
end
```

### result

```rbs
class P
  def tags: -> Array[String]
  def tags=: (Array[String] tags) -> Array[String]
  def first_tag: -> String?
end
```
