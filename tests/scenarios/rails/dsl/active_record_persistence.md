# Rails / DSL / Active Record Persistence

## Resolve instance persistence methods

```yaml
known_issue: true
```

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base
  def persist = save

  def persist! = save!

  def rename(name) = update(name: name)

  def refresh = reload

  def remove = destroy

  def saved? = persisted?
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
  def persist: -> bool
  def persist!: -> bool
  def rename: (untyped name) -> bool
  def refresh: -> User
  def remove: -> (User | false)
  def saved?: -> bool
end
```

## Resolve legacy dynamic finders

```yaml
known_issue: true
```

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base; end

class UserLookup
  def by_email(email) = User.find_by_email(email)

  def by_email!(email) = User.find_by_email!(email)

  def all_admins = User.find_all_by_role('admin')
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
end

class UserLookup
  def by_email: (untyped email) -> User?
  def by_email!: (untyped email) -> User
  def all_admins: -> untyped
end
```

## Resolve destructive relation methods

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base
  def self.deactivate_all = where(active: true).update_all(active: false)

  def self.purge = where(active: false).delete_all
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
  def self.deactivate_all: -> Integer
  def self.purge: -> Integer
end
```

## Resolve batch enumerator and class metadata

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base
  def self.bulk_disable = in_batches.update_all(active: false)

  def self.table = table_name
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
  def self.bulk_disable: -> Integer
  def self.table: -> String
end
```

## Resolve Active Record class metadata and read only methods

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base
  def association_metadata = self.class.reflections

  def base_model = self.class.base_class

  def readonly_record = readonly!
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
  def association_metadata: -> untyped
  def base_model: -> untyped
  def readonly_record: -> untyped
end
```

## increment! and decrement! return the record

```yaml
rails_version: 7.1.0
```

### update

```ruby
class ActiveRecord::Base; end

class User < ActiveRecord::Base
  def bump = increment!(:visits)

  def drop = decrement!(:visits)
end
```

### result

```rbs
class ActiveRecord::Base
end

class User < ActiveRecord::Base
  def bump: -> User
  def drop: -> User
end
```
