# Rails / DSL / Active Model Validations

## Resolve errors and validity checks on models

### update

```ruby
class ActiveRecord::Base; end

class Report < ActiveRecord::Base
  def issues = errors

  def ok? = valid?

  def broken? = invalid?
end
```

### result

```rbs
class ActiveRecord::Base
end

class Report < ActiveRecord::Base
  def issues: -> ActiveModel::Errors
  def ok?: -> bool
  def broken?: -> bool
end
```

## Resolve errors on ActiveModel includers

### update

```ruby
module ActiveModel::Model; end

class SearchForm
  include ActiveModel::Model

  def issues = errors
end
```

### result

```rbs
module ActiveModel::Model
end

class SearchForm
  include ActiveModel::Model

  def issues: -> ActiveModel::Errors
end
```

## Resolve the validator API in validator subclasses

### update

```ruby
class ActiveModel::Validator; end
class ActiveModel::EachValidator < ActiveModel::Validator; end

class SlugValidator < ActiveModel::EachValidator
  def validate_each(record, attribute, value) = options

  def fields = attributes

  def label = kind
end

class ScopedSlugValidator < SlugValidator
  def settings = options
end

class PlainValidator < ActiveModel::Validator
  def settings = options

  def label = kind
end

class OwnOptionsValidator < ActiveModel::Validator
  def options = 1

  def settings = options
end
```

### result

```rbs
class ActiveModel::EachValidator < ActiveModel::Validator
end

class ActiveModel::Validator
end

class OwnOptionsValidator < ActiveModel::Validator
  def options: -> 1
  def settings: -> 1
end

class PlainValidator < ActiveModel::Validator
  def settings: -> Hash[untyped, untyped]
  def label: -> Symbol
end

class ScopedSlugValidator < SlugValidator
  def settings: -> Hash[untyped, untyped]
end

class SlugValidator < ActiveModel::EachValidator
  def validate_each: (untyped record, untyped attribute, untyped value) -> Hash[untyped, untyped]
  def fields: -> Array[untyped]
  def label: -> Symbol
end
```
