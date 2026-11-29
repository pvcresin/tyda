# Known Issues / Collection Mutation

## Appending in a loop inside a yielding block keeps a fixed-size tuple

### update

```ruby
class Svc
  def locked(name)
    Locker.acquire(name) { yield }
  end

  def call(choices)
    @votes = []
    locked("x") do
      choices.each { |choice| @votes << Integer(choice) }
    end
    @votes
  end
end
```

### result

```rbs
class Svc
  def locked: (String name) { () -> untyped } -> untyped
  def call: (untyped choices) -> Array[Integer]
end
```

## Iterating an array joined around an untyped part keeps only the last literal

### update

```ruby
class Order
  def columns(more)
    columns = ["type"] + more + ["last"]
    columns.each { |field| field }
  end
end
```

### result

```rbs
class Order
  def columns: (untyped more) -> Array[untyped]
end
```
