# Known Issues / Sorbet RBS Comment Signatures

## A Sorbet signature attaches across a blank line

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  #: -> String

  def blank = 1
end
```

### result

```rbs
class A
  def blank: -> String
end
```

## A Sorbet signature attaches across a regular comment

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  #: -> String
  # @return [String] the name
  def commented = 1
end
```

### result

```rbs
class A
  def commented: -> String
end
```

## A Sorbet signature without a space after the colon

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  #:-> String
  def nospace = 1
end
```

### result

```rbs
class A
  def nospace: -> String
end
```

## A signature without a space after the colon

### update

```ruby
class A
  #:-> String
  def nospace = 1
end
```

### result

```rbs
class A
  def nospace: -> String
end
```

## A comment-only line inside a multi-line signature

### update

`sorbet/config`

```ruby
.
```

```ruby
class K
  #: (
  #|   # the input
  #|   String value
  #| ) -> String
  def identity(value)
    value
  end
end
```

### result

```rbs
class K
  def identity: (String value) -> String
end
```

## Trailing comments inside a multi-line return type

### update

`sorbet/config`

```ruby
.
```

```ruby
class K
  #: -> [
  #|   String, # name
  #|   Integer # age
  #| ]
  def person
    ["Alice", 30]
  end
end
```

### result

```rbs
class K
  def person: -> [String, Integer]
end
```

## A multi-line attr type with the union operator at a line start

### update

`sorbet/config`

```ruby
.
```

```ruby
class K
  #: Integer
  #| | String
  attr_reader :attr1
end
```

### result

```rbs
class K
  def attr1: -> (Integer | String)
end
```

## A multi-line attr type with the union operator at a line end

### update

`sorbet/config`

```ruby
.
```

```ruby
class K
  #: Integer |
  #| String
  attr_reader :attr2
end
```

### result

```rbs
class K
  def attr2: -> (Integer | String)
end
```

## Unknown type names in a signature become untyped

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  #: (Int) -> Strng
  def m(x) = 1
end
```

### result

```rbs
class A
  def m: (untyped x) -> untyped
end
```

## An unknown type name in a local assertion becomes untyped

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def l
    x = 1 #: Int
    x
  end
end
```

### result

```rbs
class A
  def l: -> untyped
end
```

## A block param type of a signed initialize reaches the caller block

### update

`sorbet/config`

```ruby
.
```

```ruby
class K
  #: { (Integer) -> void } -> void
  def initialize(&blk); end
end

class Use
  def go
    r = nil
    K.new { |i| r = i }
    r
  end
end
```

### result

```rbs
class K
  def initialize: { (Integer) -> void } -> void
end

class Use
  def go: -> Integer?
end
```

## A Sorbet signature before private attr_reader

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  #: Integer
  private attr_reader :foo
end
```

### result

```rbs
class A
  private def foo: -> Integer
end
```
