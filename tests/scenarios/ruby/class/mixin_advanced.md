# Ruby / Class / Mixin Advanced

## Use include and extend together

### update

```ruby
module InstanceMethods
  def greet = "hello"
end

module ClassMethods
  def create = "new"
end

class User
  include InstanceMethods
  extend ClassMethods

  def name = "Alice"
end
```

### result

```rbs
module ClassMethods
  def create: -> "new"
end

module InstanceMethods
  def greet: -> "hello"
end

class User
  include InstanceMethods
  extend ClassMethods

  def name: -> "Alice"
end
```

## Resolve included method with RBS annotation

### update

```ruby
module Formatter
  #: (Integer) -> String
  def format_number(n) = n.to_s
end

class Report
  include Formatter

  def summary = format_number(42)
end
```

### result

```rbs
module Formatter
  def format_number: (Integer n) -> String
end

class Report
  include Formatter

  def summary: -> String
end
```

## Prepend overrides method while keeping original type

### update

```ruby
module Logging
  def process = "logged"
end

class Worker
  prepend Logging

  def process = 42
end
```

### result

```rbs
module Logging
  def process: -> "logged"
end

class Worker
  prepend Logging

  def process: -> 42
end
```

## include with multiple args

### update

```ruby
module A
  def method_a = "a"
end

module B
  def method_b = "b"
end

class C
  include A, B

  def method_c = "c"
end
```

### result

```rbs
module A
  def method_a: -> "a"
end

module B
  def method_b: -> "b"
end

class C
  include A
  include B

  def method_c: -> "c"
end
```

## Combine RBS include and Ruby include

### update

```rbs
module Validatable
  def valid?: () -> bool
end
```

```ruby
class Form
  include Validatable

  def submit = "submitted"
end
```

### result

```rbs
class Form
  include Validatable

  def submit: -> "submitted"
end
```

## Resolve singleton method through extend

### update

```ruby
module Findable
  #: (Integer) -> String
  def find(id) = "found"
end

class Record
  extend Findable
end
```

### result

```rbs
module Findable
  def find: (Integer id) -> String
end

class Record
  extend Findable
end
```

## Plain included hook extends nested class methods

### update

```ruby
module Attachable
  def self.included(base)
    base.extend(ClassMethods)
  end

  module ClassMethods
    def build(value) = value.to_s
  end
end

class Item
  include Attachable
end

def result = Item.build(1)
```

### result

```rbs
module Attachable
  def self.included: (singleton(Item) base) -> singleton(Item)
end

module Attachable::ClassMethods
  def build: (Integer value) -> String
end

class Item
  include Attachable
  extend Attachable::ClassMethods
end

class Object < BasicObject
  def result: -> String
end
```

## Apply extend inside plain included hook branch

### update

```ruby
module Configurable
  def self.included(base)
    if defined?(base)
      base.extend(BuilderMethods)
    end
  end

  module BuilderMethods
    def enabled? = true
  end
end

class Entry
  include Configurable
end

def check = Entry.enabled?
```

### result

```rbs
module Configurable
  def self.included: (singleton(Entry) base) -> singleton(Entry)?
end

module Configurable::BuilderMethods
  def enabled?: -> true
end

class Entry
  include Configurable
  extend Configurable::BuilderMethods
end

class Object < BasicObject
  def check: -> true
end
```

## Resolve nested ClassMethods convention without hook or Concern

### update

```ruby
module Worker
  module ClassMethods
    def perform_async = :queued
  end
end

class Job
  include Worker
end

def result = Job.perform_async
```

### result

```rbs
class Job
  include Worker
end

class Object < BasicObject
  def result: -> :queued
end

module Worker
end

module Worker::ClassMethods
  def perform_async: -> :queued
end
```

## Resolve cross-file nested ClassMethods convention

### update

`lib/worker.rb`

```ruby
module Worker
  module ClassMethods
    def perform_in(interval) = interval
  end
end
```

```ruby
class Job
  include Worker
end

def result = Job.perform_in(5)
```

### result

```rbs
class Job
  include Worker
end

class Object < BasicObject
  def result: -> Integer
end
```

## Apply plain included hook extend across files

### update

`lib/feature.rb`

```ruby
module Feature
  def self.included(base)
    base.extend(ClassMethods)
  end

  module ClassMethods
    def label = "label"
  end
end
```

```ruby
class Item
  include Feature
end

def label = Item.label
```

### result

```rbs
class Item
  include Feature
  extend Feature::ClassMethods
end

class Object < BasicObject
  def label: -> "label"
end
```

## Static receiver include links project module

### update

```ruby
module Shared
  def label = "label"
end

class Item
end

Item.include Shared

def label = Item.new.label
```

### result

```rbs
class Item
  include Shared
end

class Object < BasicObject
  def label: -> "label"
end

module Shared
  def label: -> "label"
end
```

## Static dispatch mixin calls link project modules

### update

```ruby
module Builder
  def build = :built
end

module Wrapper
  def name = "wrapped"
end

class Entry
  def name = "entry"
end

Entry.public_send(:extend, Builder)
Entry.send(:prepend, Wrapper)

def built = Entry.build
def name = Entry.new.name
```

### result

```rbs
module Builder
  def build: -> :built
end

class Entry
  extend Builder
  prepend Wrapper

  def name: -> "entry"
end

class Object < BasicObject
  def built: -> :built
  def name: -> "wrapped"
end

module Wrapper
  def name: -> "wrapped"
end
```

## Plain extended hook includes nested instance methods

### update

```ruby
module Usable
  def self.extended(base)
    base.include(InstanceMethods)
  end

  module InstanceMethods
    def tag = :tag
  end
end

class Record
  extend Usable
end

def tag = Record.new.tag
```

### result

```rbs
class Object < BasicObject
  def tag: -> :tag
end

class Record
  extend Usable
  include Usable::InstanceMethods
end

module Usable
  def self.extended: (singleton(Record) base) -> singleton(Record)
end

module Usable::InstanceMethods
  def tag: -> :tag
end
```

## Plain prepended hook extends nested class methods

### update

```ruby
module Wrapped
  def self.prepended(base)
    base.extend(ClassMethods)
  end

  def name = "wrapped"

  module ClassMethods
    def build = :built
  end
end

class Entry
  prepend Wrapped

  def name = "entry"
end

def built = Entry.build
def name = Entry.new.name
```

### result

```rbs
class Entry
  prepend Wrapped
  extend Wrapped::ClassMethods

  def name: -> "entry"
end

class Object < BasicObject
  def built: -> :built
  def name: -> "wrapped"
end

module Wrapped
  def self.prepended: (singleton(Entry) base) -> singleton(Entry)
  def name: -> "wrapped"
end

module Wrapped::ClassMethods
  def build: -> :built
end
```

## Infer mixin hook targets from runtime callbacks

### update

```ruby
module M
  module ClassMethods
    def foo = 'foo'
  end

  def self.included(other)
    other.extend(ClassMethods)
  end
end

class A
  include M
end

class B
  include M
end

p A.foo
p B.foo
```

### result

```rbs
class A
  include M
  extend M::ClassMethods
end

class B
  include M
  extend M::ClassMethods
end

module M
  def self.included: ((singleton(A) | singleton(B)) other) -> (singleton(A) | singleton(B))
end

module M::ClassMethods
  def foo: -> "foo"
end
```

## Plain included hook includes a module through send

### update

```ruby
module Countable
  def self.included(base)
    base.send :include, Counter
  end

  module Counter
    def count = 1
  end
end

class Basket
  include Countable
end

def total = Basket.new.count
```

### result

```rbs
class Basket
  include Countable
  include Countable::Counter
end

module Countable
  def self.included: (singleton(Basket) base) -> singleton(Basket)
end

module Countable::Counter
  def count: -> 1
end

class Object < BasicObject
  def total: -> Integer
end
```

## Mixin call on a constant inside a method body adds the module

### update

```ruby
module Greeting
  def greet = "hi"
end

class Visitor
end

module Setup
  def self.prepare = Visitor.include(Greeting)
end

def welcome = Visitor.new.greet
```

### result

```rbs
module Greeting
  def greet: -> "hi"
end

class Object < BasicObject
  def welcome: -> "hi"
end

module Setup
  def self.prepare: -> singleton(Visitor)
end

class Visitor
  include Greeting
end
```

## Mixin call on a constant inside a block adds the module

### update

```ruby
module Labels
  def label = :tag
end

class Box
end

[1].each do
  Box.send(:include, Labels)
end

def box_label = Box.new.label
```

### result

```rbs
class Box
  include Labels
end

module Labels
  def label: -> :tag
end

class Object < BasicObject
  def box_label: -> :tag
end
```

## Class macro written in Ruby includes modules into its caller

### update

```ruby
module ActsAsRanked
  def acts_as_ranked
    include Ranked
    send :include, Scored
  end

  module Ranked
    def rank = 1
  end

  module Scored
    def score = 2.0
  end
end

class Player
  extend ActsAsRanked
  acts_as_ranked
end

def player_rank = Player.new.rank
def player_score = Player.new.score
```

### result

```rbs
module ActsAsRanked
  def acts_as_ranked: -> untyped
end

module ActsAsRanked::Ranked
  def rank: -> 1
end

module ActsAsRanked::Scored
  def score: -> Float
end

class Object < BasicObject
  def player_rank: -> 1
  def player_score: -> Float
end

class Player
  extend ActsAsRanked
  include ActsAsRanked::Ranked
  include ActsAsRanked::Scored
end
```

## Class macro includes a module only when every call reaches the include

```ruby
module Tracked
  def track = 1
end

module Audited
  def audit = 2
end

module Macros
  def audited
    include Audited
    nil
  end

  def tracks(on: false)
    return unless on

    include Tracked
    nil
  end
end

class Order
  extend Macros
  audited
  tracks on: true

  def a = audit
  def b = track
end
```

### result

```rbs
module Audited
  def audit: -> 2
end

module Macros
  def audited: -> nil
  def tracks: (?on: bool) -> nil
end

class Order
  extend Macros
  include Audited

  def a: -> 2
  def b: -> untyped
end

module Tracked
  def track: -> 1
end
```
