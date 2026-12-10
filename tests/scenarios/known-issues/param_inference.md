# Known Issues / Parameter Inference

## A guard on an unknown call result keeps the parameter untyped in the display path

### update

```ruby
class Finder
  def initialize(cursor)
    decoded = decode(cursor)
    return unless decoded
    after(decoded, 1)
  end

  def first_page(limit) = after(nil, limit)

  def after(cursor, limit) = first?(cursor)

  def first?(cursor) = cursor.nil?

  def decode(cursor) = Cursor.parse(cursor)
end
```

### result

```rbs
class Finder
  def initialize: (untyped cursor) -> void
  def first_page: (untyped limit) -> untyped
  def after: (untyped cursor, Integer limit) -> untyped
  def first?: (untyped cursor) -> untyped
  def decode: (untyped cursor) -> untyped
end
```

## A method that returns its argument gives each caller the union of all arguments

### update

```ruby
class Pipeline; end
class Release; end
class User; end

module CreatedAtFilter
  def by_created_at(items)
    items = items.itself if @flag
    items
  end
end

class PipelinesFinder
  include CreatedAtFilter
  def execute = by_created_at(Pipeline.new)
end

class ReleasesFinder
  include CreatedAtFilter
  def execute = by_created_at(Release.new)
end

class UsersFinder
  include CreatedAtFilter
  def execute = by_created_at(User.new)
end
```

### result

```rbs
module CreatedAtFilter
  def by_created_at: ((Pipeline | Release | User) items) -> (Pipeline | Release | User)
end

class Pipeline
end

class PipelinesFinder
  include CreatedAtFilter

  def execute: -> Pipeline
end

class Release
end

class ReleasesFinder
  include CreatedAtFilter

  def execute: -> Release
end

class User
end

class UsersFinder
  include CreatedAtFilter

  def execute: -> User
end
```

## A caller with an unknown argument gets other callers' arguments back within one file

### update

```ruby
module Naming
  def file_name(name)
    name
  end
end

class Pages
  include Naming

  def show
    deliver(filename: file_name("page.pdf"))
  end

  def deliver(options = {})
    nil
  end
end

class Uploads
  include Naming

  def show
    @upload = find_upload
    deliver(filename: file_name(@upload.filename))
  end

  def deliver(options = {})
    nil
  end
end
```

### result

```rbs
module Naming
  def file_name: [N] (N name) -> N
end

class Pages
  include Naming

  def show: -> nil
  def deliver: (?(Hash[untyped, untyped] | { filename: String }) options) -> nil
end

class Uploads
  include Naming

  def show: -> nil
  def deliver: (?(Hash[untyped, untyped] | { filename: untyped }) options) -> nil
end
```

## A caller with an unknown argument gets other files' arguments back in the display path

### update

### file: app/naming.rb

```ruby
module Naming
  def file_name(name)
    name
  end
end
```

### file: app/pages.rb

```ruby
class Pages
  include Naming

  def show
    deliver(filename: file_name("page.pdf"))
  end

  def deliver(options = {})
    nil
  end
end
```

```ruby
class Uploads
  include Naming

  def show
    @upload = find_upload
    deliver(filename: file_name(@upload.filename))
  end

  def deliver(options = {})
    nil
  end
end
```

### result

```rbs
class Uploads
  include Naming

  def show: -> nil
  def deliver: (?(Hash[untyped, untyped] | { filename: untyped }) options) -> nil
end
```

## A call on the right of `&&` whose left is always nil adds nothing to the parameter

### update

```ruby
class UnreachableAndArgument
  def run
    value = nil
    value && take(value)
  end

  def take(value) = value.size
end
```

### result

```rbs
class UnreachableAndArgument
  def run: -> nil
  def take: (untyped value) -> untyped
end
```

## A guard on an ivar from a constructor argument does not bind another method's parameter

### update

```ruby
class Installer
  def initialize(options)
    @format = options[:format]
  end

  def name_for(filename)
    if @format
      "formatted"
    else
      filename
    end
  end
end
```

### result

```rbs
class Installer
  def initialize: (untyped options) -> void
  def name_for: [F] (F filename) -> ("formatted" | F)
end
```

## An argument from a method that returns a partly unknown hash narrows the parameter

### update

### file: app/dismissible_alert.rb

```ruby
class DismissibleAlert < Alert
  def initialize(args = {})
    super(**args.merge(alert_options: html_options))
  end

  def html_options
    options = find_options&.dup || {}
    options[:class] = "persistent"
    options
  end
end
```

### file: app/form.rb

```ruby
class Form
  def errors
    Alert.new(title: "x", alert_options: { id: "error", class: "mb" })
  end
end
```

```ruby
class Alert
  def initialize(title: nil, alert_options: {})
    @title = title
    @alert_options = alert_options
  end
end
```

### result

```rbs
class Alert
  def initialize: (?title: String?, ?alert_options: untyped) -> void
end
```

## A nil guard on a parameter keeps its call-site type in the ivar

```ruby
class Name
  attr_reader :value

  def initialize(value:)
    raise ArgumentError unless value
    @value = value
  end
end

class NilCheckedName
  attr_reader :value

  def initialize(value:)
    raise ArgumentError if value.nil?
    @value = value
  end
end

Name.new(value: "x")
NilCheckedName.new(value: "x")
```

### result

```rbs
class Name
  def value: -> String
  def initialize: (value: String) -> void
end

class NilCheckedName
  def value: -> String
  def initialize: (value: String) -> void
end
```

## A method signed in an RBS file passes argument types to callees

### update

```ruby
class K
  def m(x)
    helper(x)
  end

  def helper(a)
    a.to_s
    1
  end
end
```

```rbs
class K
  def m: (Integer x) -> void
end
```

### result

```rbs
class K
  def m: (Integer x) -> void
  def helper: (Integer a) -> 1
end
```
