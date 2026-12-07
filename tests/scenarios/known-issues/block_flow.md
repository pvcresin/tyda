# Known Issues / Block Flow

## A local assigned in a `super` block keeps the assigned value

### update

```ruby
class Base
  def pair = yield(1, "a")

  def direct
    out = nil
    pair { |number, label| out = [number, label] }
    out
  end
end

class Child < Base
  def pair
    out = nil
    super { |number, label| out = [number, label] }
    out
  end
end
```

### result

```rbs
class Base
  def pair: [R] { (Integer, String) -> R } -> R
  def direct: -> [1, "a"]
end

class Child < Base
  def pair: -> [1, "a"]
end
```
