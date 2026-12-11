# Rails / Active Record / Mattr Accessor

## Generate mattr_accessor class readers and writers

```yaml
known_issue: true
```

### update

```ruby
class AppConfig
  mattr_accessor :site_name
end
```

### result

```rbs
class AppConfig
  def site_name: -> untyped
  def site_name=: (untyped site_name) -> untyped
  def self.site_name: -> untyped
  def self.site_name=: (untyped site_name) -> untyped
end
```

## Generate only mattr_reader readers

```yaml
known_issue: true
```

### update

```ruby
class Settings
  mattr_reader :version
end
```

### result

```rbs
class Settings
  def version: -> untyped
  def self.version: -> untyped
end
```

## Generate only mattr_writer writers

```yaml
known_issue: true
```

### update

```ruby
class Logger
  mattr_writer :log_level
end
```

### result

```rbs
class Logger
  def log_level=: (untyped log_level) -> untyped
  def self.log_level=: (untyped log_level) -> untyped
end
```

## cattr_accessor works like mattr_accessor

```yaml
known_issue: true
```

### update

```ruby
class Cache
  cattr_accessor :store
end
```

### result

```rbs
class Cache
  def store: -> untyped
  def store=: (untyped store) -> untyped
  def self.store: -> untyped
  def self.store=: (untyped store) -> untyped
end
```

## cattr_reader / cattr_writer

```yaml
known_issue: true
```

### update

```ruby
class Db
  cattr_reader :pool_size
  cattr_writer :timeout
end
```

### result

```rbs
class Db
  def pool_size: -> untyped
  def timeout=: (untyped timeout) -> untyped
  def self.pool_size: -> untyped
  def self.timeout=: (untyped timeout) -> untyped
end
```
