# Rails / void by convention

## A set_ method keeps the type its call resolves to

### update

```ruby
class Member < ApplicationRecord
  def set_total = compute_total

  #: -> Integer
  def compute_total = 1
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_total: -> Integer
  def compute_total: -> Integer
end
```

## A set_ method with a conditional call is optional

### update

```ruby
class Member < ApplicationRecord
  def set_total(flag)
    if flag
      compute_total
    end
  end

  #: -> Integer
  def compute_total = 1
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_total: (untyped flag) -> Integer?
  def compute_total: -> Integer
end
```

## A set_ method whose call stays unknown is void

### update

```ruby
class Member < ApplicationRecord
  def set_mystery = mystery_call.frobnicate
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_mystery: -> void
end
```

## A caller of a set_ method sees its type

### update

```ruby
class Member < ApplicationRecord
  def reset_total = set_total
  def reset_mystery = set_mystery
  def set_total = compute_total
  def set_mystery = mystery_call.frobnicate

  #: -> Integer
  def compute_total = 1
end
```

### result

```rbs
class Member < ApplicationRecord
  def reset_total: -> Integer
  def reset_mystery: -> void
  def set_total: -> Integer
  def set_mystery: -> void
  def compute_total: -> Integer
end
```

## A set_ method calling another file keeps its type

### update

### file: app/models/total.rb

```ruby
class Total
  #: -> Integer
  def self.compute = 1
end
```

```ruby
class Member < ApplicationRecord
  def set_total = Total.compute
  def reset_total = set_total
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_total: -> Integer
  def reset_total: -> Integer
end
```
