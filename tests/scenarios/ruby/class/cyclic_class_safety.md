# Ruby / Class / Cyclic Class Safety

## Self superclass does not hang

```yaml
known_issue: true
```

### update

```ruby
class A < A
end

def f = A.new
```

### result

```rbs
class A
end

class Object < BasicObject
  def f: -> A
end
```

## Self include does not hang

```yaml
known_issue: true
```

### update

```ruby
module M
  include M
end

class C
  include M
end

def f = C.new
```

### result

```rbs
class C
  include M
end

module M
end

class Object < BasicObject
  def f: -> C
end
```

## Mutual include does not hang

### update

```ruby
module A
  include B
end

module B
  include A
end

class C
  include A
end

def f = C.new
```

### result

```rbs
module A
  include B
end

module B
  include A
end

class C
  include A
end

class Object < BasicObject
  def f: -> C
end
```
