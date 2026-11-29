# Known Issues / Collection Mutation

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
