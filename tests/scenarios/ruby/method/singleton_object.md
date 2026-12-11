# Ruby / Method / Singleton Object

## Singleton method on an object local keeps its identity

### update

```ruby
def build
  item = Object.new
  def item.value = :ready
  item.value
end
```

### result

```rbs
class Object < BasicObject
  def build: -> :ready
end
```

## Dynamic singleton definition resolves a static method name

```yaml
known_issue: true
```

### update

```ruby
class Registry
  define_singleton_method(:fetch) do |key|
    key
  end

  def self.read = fetch(:value)
end
```

### result

```rbs
class Registry
  def self.fetch: [K] (K key) -> K
  def self.read: -> :value
end
```
