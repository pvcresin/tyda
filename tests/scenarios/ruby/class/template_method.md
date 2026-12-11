# Ruby / Class / Template Method

## Parent calls subclass method in same file

### update

```ruby
class Base
  def run = name
end

class Child < Base
  def name = "world"
end
```

### result

```rbs
class Base
  def run: -> "world"
end

class Child < Base
  def name: -> "world"
end
```

## Parent calls subclass method in another file

### update

```ruby
class Base
  def greeting = "hello"
end

class Child < Base
  def name = "world"
end
```

```ruby
class Base
  def run = name
end
```

### result

```rbs
class Base
  def greeting: -> "hello"
  def run: -> "world"
end
```

## Union return values from multiple subclasses

### update

```ruby
class Animal
  def speak = sound
end

class Dog < Animal
  def sound = "woof"
end

class Cat < Animal
  def sound = "meow"
end
```

### result

```rbs
class Animal
  def speak: -> ("meow" | "woof")
end

class Cat < Animal
  def sound: -> "meow"
end

class Dog < Animal
  def sound: -> "woof"
end
```

## Chain calls on subclass return value

### update

```ruby
class Account
  def user = "admin"
end

class BaseAction
  def process = target_account.user
end

class ModerationAction < BaseAction
  def target_account = Account.new
end
```

### result

```rbs
class Account
  def user: -> "admin"
end

class BaseAction
  def process: -> "admin"
end

class ModerationAction < BaseAction
  def target_account: -> Account
end
```

## Method call references class from another file

### update

```ruby
class User
  def email = "user@example.com"
end
```

```ruby
class Controller
  def show
    user = User.new
    user.email
  end
end
```

### result

```rbs
class Controller
  def show: -> "user@example.com"
end
```

## Inheritance chain across files

### update

```ruby
class ConcreteAction < BaseAction
  def prepare = "done"
end
```

```ruby
class BaseAction
  def execute = prepare
end
```

### result

```rbs
class BaseAction
  def execute: -> "done"
end
```

## Parent call through an abstract raise uses the subclass method

### update

```ruby
class Base
  def run = name
  def name = raise(NotImplementedError)
end

class Child < Base
  def name = "world"
end
```

### result

```rbs
class Base
  def run: -> "world"
  def name: -> bot
end

class Child < Base
  def name: -> "world"
end
```

## A module method ending in an abstract method returns what the including classes define

### update

```ruby
module Tracker
  def run
    prepare
    track
  end

  def prepare = nil

  def track = raise(NotImplementedError)
end

class ProjectTracker
  include Tracker

  def track = "project"
end

class GroupTracker
  include Tracker

  def track = :group
end
```

### result

```rbs
class GroupTracker
  include Tracker

  def track: -> :group
end

class ProjectTracker
  include Tracker

  def track: -> "project"
end

module Tracker
  def run: -> ("project" | :group)
  def prepare: -> nil
  def track: -> bot
end
```

## A module method ending in an abstract method with an unknown override is untyped

### update

```ruby
module Tracker
  def run = track

  def track = raise NotImplementedError, "define track"
end

class ProjectTracker
  include Tracker

  def track = Metrics.add_event(:project)
end
```

### result

```rbs
class ProjectTracker
  include Tracker

  def track: -> untyped
end

module Tracker
  def run: -> untyped
  def track: -> bot
end
```

## An abstract method inside a union adds what the including classes define

```yaml
known_issue: true
```

### update

```ruby
module Tracker
  def run(flag)
    flag ? 1 : track
  end

  def track = raise(NotImplementedError)
end

class ProjectTracker
  include Tracker

  def track = "project"
end
```

### result

```rbs
class ProjectTracker
  include Tracker

  def track: -> "project"
end

module Tracker
  def run: (untyped flag) -> (1 | "project")
  def track: -> bot
end
```

## A module method ending in an abstract method nobody defines never returns

### update

```ruby
module Tracker
  def run = track

  def track = raise(NotImplementedError)
end
```

### result

```rbs
module Tracker
  def run: -> bot
  def track: -> bot
end
```

## A module method ending in an abstract method no including class defines never returns

### update

```ruby
module Tracker
  def run = track

  def track = raise(NotImplementedError)
end

class ProjectTracker
  include Tracker
end
```

### result

```rbs
class ProjectTracker
  include Tracker
end

module Tracker
  def run: -> bot
  def track: -> bot
end
```

## Extending or prepending a module does not replace its abstract method

### update

```ruby
module Tracker
  def run = track

  def track = raise(NotImplementedError)
end

class Util
  extend Tracker

  def track = "instance"
end

class Wrapper
  prepend Tracker

  def track = "wrapped"
end
```

### result

```rbs
module Tracker
  def run: -> bot
  def track: -> bot
end

class Util
  extend Tracker

  def track: -> "instance"
end

class Wrapper
  prepend Tracker

  def track: -> "wrapped"
end
```

## A call on one including class reads only that class's method

### update

```ruby
module Tracker
  def run = track

  def track = raise(NotImplementedError)
end

class ProjectTracker
  include Tracker

  def track = "project"
end

class GroupTracker
  include Tracker

  def track = :group
end

class Report
  def group = GroupTracker.new.run
  def project = ProjectTracker.new.run
end
```

### result

```rbs
class GroupTracker
  include Tracker

  def track: -> :group
end

class ProjectTracker
  include Tracker

  def track: -> "project"
end

class Report
  def group: -> :group
  def project: -> "project"
end

module Tracker
  def run: -> ("project" | :group)
  def track: -> bot
end
```

## A call in another file on one including class reads only that class's method

### update

### file: tracker.rb

```ruby
module Tracker
  def run = track

  def track = raise(NotImplementedError)
end

class ProjectTracker
  include Tracker

  def track = "project"
end

class GroupTracker
  include Tracker

  def track = :group
end
```

```ruby
class OtherReport
  def group = GroupTracker.new.run
end
```

### result

```rbs
class OtherReport
  def group: -> :group
end
```

## Parent call passes its arguments to a subclass method

### update

```ruby
class Base
  def run = step(1)
end

class Child < Base
  def step(value) = value.to_s
end
```

### result

```rbs
class Base
  def run: -> String
end

class Child < Base
  def step: (Integer value) -> String
end
```

## Parent call passes its arguments to a subclass override of a default hook

```yaml
known_issue: true
```

### update

```ruby
class Base
  def run = hook(1)
  def hook(value) = nil
end

class Child < Base
  def hook(value) = value
end
```

### result

```rbs
class Base
  def run: -> 1?
  def hook: (Integer value) -> nil
end

class Child < Base
  def hook: [V] (V value) -> V
end
```
