# Ruby / Control / Conditional Assign

## Local variable ||= assignment

### update

```ruby
def foo
  x = nil
  x ||= "hello"
  x
end
```

### result

```rbs
class Object < BasicObject
  def foo: -> "hello"
end
```

## Local variable &&= assignment

### update

```ruby
def bar
  x = "hello"
  x &&= 42
  x
end
```

### result

```rbs
class Object < BasicObject
  def bar: -> 42
end
```

## ||= on false uses right-hand side

### update

```ruby
def from_false
  x = false
  x ||= "hello"
end
```

### result

```rbs
class Object < BasicObject
  def from_false: -> "hello"
end
```

## Instance variable ||= assignment

### update

```ruby
class Cache
  def get
    @value ||= "default"
  end
end
```

### result

```rbs
class Cache
  def get: -> "default"
end
```

## Instance variable &&= assignment

### update

```ruby
class Config
  def update
    @setting &&= "new_value"
  end
end
```

### result

```rbs
class Config
  def update: -> nil
end
```

## &&= on false keeps false

### update

```ruby
def keep_false
  x = false
  x &&= 42
end
```

### result

```rbs
class Object < BasicObject
  def keep_false: -> false
end
```

## Return type from ||= assignment

### update

```ruby
def compute(x)
  result = x
  result ||= 0
  result
end
compute("hello")
```

### result

```rbs
class Object < BasicObject
  def compute: (String x) -> String
end
```

## Assignment in a condition narrows the bound variable

### update

```ruby
class Parser
  def first_capture
    if m = "hello world".match(/(\w+)/)
      m[1]
    end
  end

  def all_pre
    out = []
    while m = "abc".match(/(\w)/)
      out << m.pre_match
      break
    end
    out
  end
end
```

### result

```rbs
class Parser
  def first_capture: -> String?
  def all_pre: -> Array[String]
end
```

## Attribute ||= keeps a reader defined later

### update

```ruby
class Post
  def fill_visibility
    self.visibility ||= :public
  end

  #: -> String?
  def visibility = nil

  #: (String | Symbol) -> void
  def visibility=(value); end
end
```

### result

```rbs
class Post
  def fill_visibility: -> (String | :public)
  def visibility: -> String?
  def visibility=: ((String | Symbol) value) -> void
end
```

## Attribute ||= with a reader that stays unknown is untyped

```yaml
known_issue: true
```

### update

```ruby
class Post
  def fill_visibility
    self.visibility ||= :public
  end
end
```

### result

```rbs
class Post
  def fill_visibility: -> untyped
end
```

## Attribute ||= in a module reads the reader of the including class

### update

```ruby
module Visibility
  def fill_visibility
    self.visibility ||= from_account
  end

  def from_account = locked? ? :private : :public
end

class Post
  include Visibility

  #: -> String?
  def visibility = nil

  #: (String | Symbol) -> void
  def visibility=(value); end

  def locked? = true
end
```

### result

```rbs
class Post
  include Visibility

  def visibility: -> String?
  def visibility=: ((String | Symbol) value) -> void
  def locked?: -> true
end

module Visibility
  def fill_visibility: -> (String | :private | :public)
  def from_account: -> (:private | :public)
end
```

## Attribute ||= in a module reads the reader of an including class in another file

### update

### file: post.rb

```ruby
class Post
  include Visibility

  #: -> String?
  def visibility = nil

  #: (String | Symbol) -> void
  def visibility=(value); end
end
```

```ruby
module Visibility
  def fill_visibility
    self.visibility ||= :public
  end
end
```

### result

```rbs
module Visibility
  def fill_visibility: -> (String | :public)
end
```
