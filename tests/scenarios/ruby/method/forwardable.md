# Ruby / Method / Forwardable

## def_delegators

```yaml
known_issue: true
```

### update

```ruby
class A
  extend Forwardable

  def_delegators :@io, :puts, :print
end
```

### result

```rbs
class A
  extend Forwardable

  def puts: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
  def print: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
end
```

## def_delegator

```yaml
known_issue: true
```

### update

```ruby
class A
  extend Forwardable

  def_delegator :@output, :write
end
```

### result

```rbs
class A
  extend Forwardable

  def write: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
end
```

## Follow delegated helper method statically

### update

```ruby
class Backend
  def status = true
end

class A
  extend Forwardable

  def backend = Backend.new
  def_delegator :backend, :status
end
```

### result

```rbs
class A
  extend Forwardable

  def backend: -> Backend
  def status: -> true
end

class Backend
  def status: -> true
end
```

## def_delegator with alias

```yaml
known_issue: true
```

### update

```ruby
class A
  extend Forwardable

  def_delegator :@backend, :execute, :run
end
```

### result

```rbs
class A
  extend Forwardable

  def run: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
end
```

## def_delegators inside class << self becomes singleton method

```yaml
known_issue: true
```

### update

```ruby
module Edition
  def self.root = "root"
end

module Gitlab
  class << self
    extend Forwardable
    def_delegators :Edition, :root
  end
end
```

### result

```rbs
module Edition
  def self.root: -> "root"
end

module Gitlab
  def self.root: -> "root"
end
```

## def_instance_delegators

```yaml
known_issue: true
```

### update

```ruby
class A
  extend Forwardable

  def_instance_delegators :@io, :puts, :print
end
```

### result

```rbs
class A
  extend Forwardable

  def puts: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
  def print: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
end
```

## def_instance_delegator with alias

```yaml
known_issue: true
```

### update

```ruby
class A
  extend Forwardable

  def_instance_delegator :@backend, :execute, :run
end
```

### result

```rbs
class A
  extend Forwardable

  def run: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
end
```

## Combine multiple def_delegator and def_delegators calls

```yaml
known_issue: true
```

### update

```ruby
class A
  extend Forwardable

  def_delegators :@client, :get, :post
  def_delegator :@logger, :info, :log

  def process = "done"
end
```

### result

```rbs
class A
  extend Forwardable

  def get: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
  def post: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
  def log: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
  def process: -> "done"
end
```

## Method defined after def_delegators replaces the delegator

```yaml
known_issue: true
```

### update

```ruby
class TaskSet
  extend Forwardable

  def_delegators :@tasks, :<<, :first

  def initialize
    @tasks = []
  end

  def <<(task)
    @tasks.push(task)
    self
  end
end
```

### result

```rbs
class TaskSet
  extend Forwardable

  def first: (*untyped, **untyped) ?{ (?) -> untyped } -> untyped
  def initialize: -> void
  def <<: (untyped task) -> TaskSet
end
```
