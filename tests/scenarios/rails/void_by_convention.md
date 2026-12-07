# Rails / void by convention

## A set_ method keeps the type its call resolves to

### update

```ruby
class Member < ApplicationRecord
  def set_total = compute_total

  #: -> Integer
  def compute_total = 1
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_total: -> Integer
  def compute_total: -> Integer
end
```

## A set_ method with a conditional call is optional

### update

```ruby
class Member < ApplicationRecord
  def set_total(flag)
    if flag
      compute_total
    end
  end

  #: -> Integer
  def compute_total = 1
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_total: (untyped flag) -> Integer?
  def compute_total: -> Integer
end
```

## A set_ method whose call stays unknown is void

### update

```ruby
class Member < ApplicationRecord
  def set_mystery = mystery_call.frobnicate
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_mystery: -> void
end
```

## A conditional set_ method whose call stays unknown is void

### update

```ruby
class Member < ApplicationRecord
  def set_guarded(flag)
    if flag
      mystery_call.frobnicate
    end
  end

  def set_unguarded = mystery_call.frobnicate
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_guarded: (untyped flag) -> void
  def set_unguarded: -> void
end
```

## A method that returns a literal beside an unknown call stays untyped

### update

```ruby
class Member < ApplicationRecord
  def assign_to(group)
    return false if group.nil?

    begin
      mystery_call.frobnicate(group)
    rescue ArgumentError
      false
    end
  end

  def set_checked(flag)
    if flag
      mystery_call.frobnicate
    else
      :skipped
    end
  end

  def set_listed
    mystery_call.each { |item| return [item] if item }
    mystery_call.frobnicate
  end
end

class MysteryJob < ApplicationJob
  def perform
    mystery_call.frobnicate
  rescue ArgumentError
    true
  end
end
```

### result

```rbs
class Member < ApplicationRecord
  def assign_to: (untyped group) -> untyped
  def set_checked: (untyped flag) -> untyped
  def set_listed: -> untyped
end

class MysteryJob < ApplicationJob
  def self.perform_later: -> (false | MysteryJob)
  def self.perform_now: -> untyped
  def perform: -> untyped
end
```

## A method that returns a variable beside an unknown call stays untyped

### update

```ruby
class Member < ApplicationRecord
  def set_order(fallback)
    order = mystery_call.frobnicate
    return fallback unless order

    order
  end

  def set_cached
    return @cached if defined?(@cached)

    @cached = mystery_call.frobnicate
  end
end

class MysteryJob < ApplicationJob
  def perform
    response = mystery_call.frobnicate
    mystery_call.log(response)
    response
  end
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_order: (untyped fallback) -> untyped
  def set_cached: -> untyped
end

class MysteryJob < ApplicationJob
  def self.perform_later: -> (false | MysteryJob)
  def self.perform_now: -> untyped
  def perform: -> untyped
end
```

## A predicate is not void by convention

### update

```ruby
class Member < ApplicationRecord
  def set_flag? = mystery_call.frobnicate

  def set_flag = mystery_call.frobnicate
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_flag?: -> untyped
  def set_flag: -> void
end
```

## A method whose value its own file uses stays untyped

### update

```ruby
class Member < ApplicationRecord
  def attributes_for(time)
    { pick_up_at: set_pick_up_at(time), label: "#{set_label}" }
  end

  def set_pick_up_at(time) = mystery_call.clamp(time)

  def set_label = mystery_call.frobnicate

  def refresh
    set_touched
    return set_stamp if mystery_call

    set_stamp
  end

  def set_touched = mystery_call.frobnicate

  def set_stamp = mystery_call.frobnicate
end
```

### result

```rbs
class Member < ApplicationRecord
  def attributes_for: (untyped time) -> { pick_up_at: untyped, label: String }
  def set_pick_up_at: (untyped time) -> untyped
  def set_label: -> untyped
  def refresh: -> void
  def set_touched: -> void
  def set_stamp: -> void
end
```

## A method that only assigns or returns nil beside an unknown call is void

### update

```ruby
class Member < ApplicationRecord
  def set_flag(flag)
    self.flag = flag ? false : mystery_call.frobnicate
  end

  def flag=(value)
    @flag = value
  end

  def set_early(flag)
    return if flag
    return nil unless mystery_call

    mystery_call.frobnicate
  end

  def set_nested
    helper = -> { return true }
    mystery_call.frobnicate(helper)
  end
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_flag: (untyped flag) -> void
  def flag=: (untyped value) -> untyped
  def set_early: (untyped flag) -> void
  def set_nested: -> void
end
```

## A set_ method is void wherever the unknown method it calls is defined

### update

```ruby
class Member < ApplicationRecord
  def set_early = label

  def label
    if @custom
      @custom
    else
      "default"
    end
  end

  def custom=(value)
    @custom = value
  end

  def set_late = label

  def set_stored
    self.custom = label
  end

  def show_late = label
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_early: -> void
  def label: -> untyped
  def custom=: (untyped value) -> untyped
  def set_late: -> void
  def set_stored: -> void
  def show_late: -> untyped
end
```

## A caller of a set_ method sees its type

### update

```ruby
class Member < ApplicationRecord
  def reset_total = set_total
  def reset_mystery = set_mystery
  def set_total = compute_total
  def set_mystery = mystery_call.frobnicate
  def total_again = set_total
  def mystery_again = set_mystery

  #: -> Integer
  def compute_total = 1
end
```

### result

```rbs
class Member < ApplicationRecord
  def reset_total: -> Integer
  def reset_mystery: -> void
  def set_total: -> Integer
  def set_mystery: -> void
  def total_again: -> Integer
  def mystery_again: -> void
  def compute_total: -> Integer
end
```

## A caller passing an unknown argument sees void

### update

```ruby
class Member < ApplicationRecord
  def set_picked(items) = items.select { |item| item.ok? }
  def pick(items) = set_picked(items)

  def pick_and_count(items)
    set_picked(items)
    1
  end
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_picked: (untyped items) -> void
  def pick: (untyped items) -> void
  def pick_and_count: (untyped items) -> 1
end
```

## A set_ method calling another file keeps its type

### update

### file: app/models/total.rb

```ruby
class Total
  #: -> Integer
  def self.compute = 1
end
```

```ruby
class Member < ApplicationRecord
  def set_total = Total.compute
  def reset_total = set_total
end
```

### result

```rbs
class Member < ApplicationRecord
  def set_total: -> Integer
  def reset_total: -> Integer
end
```

## A caller in another file sees void

### update

### file: app/models/member.rb

```ruby
class Member < ApplicationRecord
  def set_mystery = mystery_call.frobnicate
  def set_total = Total.compute
end
```

### file: app/models/total.rb

```ruby
class Total
  #: -> Integer
  def self.compute = 1
end
```

```ruby
class Report
  def mystery = Member.new.set_mystery
  def total = Member.new.set_total
end
```

### result

```rbs
class Report
  def mystery: -> void
  def total: -> Integer
end
```

## A job perform method follows the same rule

### update

### file: app/models/total.rb

```ruby
class Total
  #: -> Integer
  def self.compute = 1
end
```

```ruby
class TotalJob < ApplicationJob
  def perform = Total.compute
end

class MysteryJob < ApplicationJob
  def perform = mystery_call.frobnicate
end
```

### result

```rbs
class MysteryJob < ApplicationJob
  def self.perform_later: -> (false | MysteryJob)
  def self.perform_now: -> void
  def perform: -> void
end

class TotalJob < ApplicationJob
  def self.perform_later: -> (false | TotalJob)
  def self.perform_now: -> (Integer | false)
  def perform: -> Integer
end
```

## A parent job reads the decided perform of its subclasses

### update

```ruby
class BaseJob < ApplicationJob
end

class MysteryJob < BaseJob
  def perform = mystery_call.frobnicate
end

class NilJob < BaseJob
  def perform = nil
end
```

### result

```rbs
class BaseJob < ApplicationJob
  def self.perform_later: -> (false | BaseJob)
  def self.perform_now: -> void
end

class MysteryJob < BaseJob
  def self.perform_later: -> (false | MysteryJob)
  def self.perform_now: -> void
  def perform: -> void
end

class NilJob < BaseJob
  def self.perform_later: -> (false | NilJob)
  def self.perform_now: -> (false | nil)
  def perform: -> nil
end
```

## A job module perform ending in an abstract method with unknown overrides is void

### update

```ruby
module StuckJob
  def perform
    count = 1
    track_metrics(count)
  end

  def track_metrics(count) = raise(NotImplementedError)
end

class ProjectStuckWorker
  include StuckJob

  def track_metrics(count) = Metrics.add_event(:stuck, count: count)
end
```

### result

```rbs
class ProjectStuckWorker
  include StuckJob

  def track_metrics: (untyped count) -> untyped
end

module StuckJob
  def perform: -> void
  def track_metrics: (Integer count) -> bot
end
```

## A later convention definition does not make the found definition void

### update

```ruby
class FooJob
  def perform(value) = value
end

class FooJob
  def perform = mystery_call.frobnicate
end
```

### result

```rbs
class FooJob
  def self.perform_later: (untyped value) -> (false | FooJob)
  def self.perform_now: (untyped value) -> untyped
  def perform: (untyped value) -> untyped
end
```
