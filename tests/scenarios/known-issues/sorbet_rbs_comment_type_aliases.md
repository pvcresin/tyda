# Known Issues / Sorbet RBS Comment Type Aliases

## A class that only declares a type alias keeps it

### update

`sorbet/config`

```ruby
.
```

```ruby
class Foo
  #: type ios = Integer | String
end
```

### result

```rbs
class Foo
  type ios = Integer | String
end
```

## A type alias used outside its scope is untyped

### update

`sorbet/config`

```ruby
.
```

```ruby
class Foo
  #: type ios = Integer | String
  def m = 1
end

class Other
  #: (ios) -> void
  def baz(x); end
end
```

### result

```rbs
class Foo
  type ios = Integer | String

  def m: -> 1
end

class Other
  def baz: (untyped x) -> void
end
```

## A generic type alias is expanded with its argument

### update

```ruby
class Foo
  #: type list[A] = Array[A]
  #: -> list[Integer]
  def m = [1]
end
```

### result

```rbs
class Foo
  type list[A] = Array[A]

  def m: -> Array[Integer]
end
```
