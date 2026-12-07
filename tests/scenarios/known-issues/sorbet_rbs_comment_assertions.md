# Known Issues / Sorbet RBS Comment Assertions

## An assertion after the end of a case statement

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def c(v)
    case v
    when 1 then 2
    end #: as Integer
  end
end
```

### result

```rbs
class A
  def c: (untyped v) -> Integer
end
```

## An assertion after the end of a begin block

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def b(v)
    begin
      v
    end #: as String
  end
end
```

### result

```rbs
class A
  def b: (untyped v) -> String
end
```

## An assertion after the end of a while loop

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def w(v)
    while v
      break 1
    end #: as Integer
  end
end
```

### result

```rbs
class A
  def w: (untyped v) -> Integer
end
```

## An assertion after the end of a for loop

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def f(v)
    for x in v
      x
    end #: as String
  end
end
```

### result

```rbs
class A
  def f: (untyped v) -> String
end
```

## A type annotation after the end of an if statement

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def i(v)
    if v
      1
    else
      2
    end #: Integer
  end
end
```

### result

```rbs
class A
  def i: (untyped v) -> Integer
end
```

## A cast as the last expression of a brace block

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def brace(v)
    [v].map { |x| x #: as Integer }
  end
end
```

### result

```rbs
class A
  def brace: (untyped v) -> Array[Integer]
end
```

## A cast as the last expression of a do block

### update

`sorbet/config`

```ruby
.
```

```ruby
class A
  def doend(v)
    [v].map do |x|
      x #: as Integer
    end
  end
end
```

### result

```rbs
class A
  def doend: (untyped v) -> [Integer]
end
```

## Bind self in a module body

### update

`sorbet/config`

```ruby
.
```

```ruby
class Foo
  #: -> Integer
  def self.a = 1
end

module Bar
  #: self as singleton(Foo)
  X = a
end
```

### result

```rbs
module Bar
  X: Integer
end

class Foo
  def self.a: -> Integer
end
```
