# Ruby / Method / Keyword Method Return Ref

## Resolve keyword arg identity method through another method

```yaml
known_issue: true
```

### update

```ruby
class Formatter
  def fetch(name:) = name

  def build = fetch(name: "daily")
end
```

### result

```rbs
class Formatter
  def fetch: [N] (name: N) -> N
  def build: -> "daily"
end
```

## Propagate keyword arg type across classes

```yaml
known_issue: true
```

### update

```ruby
class Service
  def call(status:) = status
end

class Controller
  def index
    svc = Service.new
    svc.call(status: "ok")
  end
end
```

### result

```rbs
class Controller
  def index: -> "ok"
end

class Service
  def call: [S] (status: S) -> S
end
```

## Infer return from method with multiple keyword args

```yaml
known_issue: true
```

### update

```ruby
class Builder
  def build(name:, count:) = name

  def run = build(name: "test", count: 5)
end
```

### result

```rbs
class Builder
  def build: [N] (name: N, count: Integer) -> N
  def run: -> "test"
end
```
