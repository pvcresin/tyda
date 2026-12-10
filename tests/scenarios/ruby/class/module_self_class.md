# Ruby / Class / Module Self Class

## A module method reads the including class through self.class

### update

```ruby
module Scoped
  def klass = self.class
  def scope_name = scope_base.to_s
end

module Named
  private

  def scope_base = :item
end

class Item
  include Scoped
  include Named

  def k = klass
  def n = scope_name
end
```

### result

```rbs
class Item
  include Scoped
  include Named

  def k: -> singleton(Item)
  def n: -> String
end

module Named
  private def scope_base: -> :item
end

module Scoped
  def klass: -> singleton(Item)
  def scope_name: -> String
end
```

## A call in a module reaches a method that uses self.class in another module

### update

```ruby
module Scoped
  def scope_all = scope_base
end

module Ordered
  private

  def scope_base = self.class.ordered
end

class Row
  include Scoped
  include Ordered

  def self.ordered = [:lft]

  def a = scope_all
  def b = scope_base
end
```

### result

```rbs
module Ordered
  private def scope_base: -> [:lft]
end

class Row
  include Scoped
  include Ordered

  def self.ordered: -> [:lft]
  def a: -> [:lft]
  def b: -> [:lft]
end

module Scoped
  def scope_all: -> [:lft]
end
```

## Each including class reads its own class from a module method

### update

```ruby
module Tabled
  def klass = self.class
  def table = self.class.table
  def fresh = self.class.new
  def label = klass.name
end

class Post
  include Tabled

  def self.table = :posts

  def k = klass
  def t = table
  def f = fresh
end

class Count
  include Tabled

  def self.table = 1

  def k = klass
  def t = table
  def l = label
end
```

### result

```rbs
class Count
  include Tabled

  def self.table: -> 1
  def k: -> singleton(Count)
  def t: -> 1
  def l: -> String?
end

class Post
  include Tabled

  def self.table: -> :posts
  def k: -> singleton(Post)
  def t: -> :posts
  def f: -> Post
end

module Tabled
  def klass: -> (singleton(Count) | singleton(Post))
  def table: -> (1 | :posts)
  def fresh: -> (Count | Post)
  def label: -> String?
end
```

## A self call between module methods keeps the including class

### update

```ruby
module Scoped
  def scope_all = scope_base
end

module Ordered
  private

  def scope_base = self.class.table
end

class Issue
  include Scoped
  include Ordered

  def self.table = :issues

  def all = scope_all
end

class Project
  include Scoped
  include Ordered

  def self.table = "projects"

  def all = scope_all
end
```

### result

```rbs
class Issue
  include Scoped
  include Ordered

  def self.table: -> :issues
  def all: -> :issues
end

module Ordered
  private def scope_base: -> ("projects" | :issues)
end

class Project
  include Scoped
  include Ordered

  def self.table: -> "projects"
  def all: -> "projects"
end

module Scoped
  def scope_all: -> ("projects" | :issues)
end
```

## A subclass of an including class reads its own class

```yaml
known_issue: true
```

### update

```ruby
module Tabled
  def klass = self.class
  def table = self.class.table
end

class Base
  include Tabled

  def self.table = :base
end

class Child < Base
  def self.table = :child

  def k = klass
  def t = table
end
```

### result

```rbs
class Base
  include Tabled

  def self.table: -> :base
end

class Child < Base
  def self.table: -> :child
  def k: -> singleton(Child)
  def t: -> :child
end

module Tabled
  def klass: -> singleton(Base)
  def table: -> (:base | :child)
end
```

## A call on an instance of one including class reads that class

### update

```ruby
module Tabled
  def klass = self.class
  def table = self.class.table
end

class Post
  include Tabled

  def self.table = :posts
end

class Count
  include Tabled

  def self.table = 1

  def other = Post.new.klass
end

class Report
  def post = Post.new.klass
  def count = Count.new.table
end
```

### result

```rbs
class Count
  include Tabled

  def self.table: -> 1
  def other: -> singleton(Post)
end

class Post
  include Tabled

  def self.table: -> :posts
end

class Report
  def post: -> singleton(Post)
  def count: -> 1
end

module Tabled
  def klass: -> (singleton(Count) | singleton(Post))
  def table: -> (1 | :posts)
end
```

## A module method in another file reads the class of the current file

### update

### file: tabled.rb

```ruby
module Tabled
  def klass = self.class
  def table = self.class.table
end
```

### file: count.rb

```ruby
class Count
  include Tabled

  def self.table = 1
end
```

```ruby
class Post
  include Tabled

  def self.table = :posts

  def k = klass
  def t = table
  def count = Count.new.table
end
```

### result

```rbs
class Post
  include Tabled

  def self.table: -> :posts
  def k: -> singleton(Post)
  def t: -> :posts
  def count: -> 1
end
```

## A module reads the classes that include it in other files

### update

### file: post.rb

```ruby
class Post
  include Tabled

  def self.table = :posts
end
```

### file: count.rb

```ruby
class Count
  include Tabled

  def self.table = 1
end
```

```ruby
module Tabled
  def klass = self.class
  def table = self.class.table
end
```

### result

```rbs
module Tabled
  def klass: -> (singleton(Count) | singleton(Post))
  def table: -> (1 | :posts)
end
```

## A module that includes the module reads only its own including classes

### update

```ruby
module Tabled
  def klass = self.class
end

module Wide
  include Tabled

  def wide = klass
end

class Post
  include Tabled
end

class Count
  include Wide

  def w = wide
end
```

### result

```rbs
class Count
  include Wide

  def w: -> singleton(Count)
end

class Post
  include Tabled
end

module Tabled
  def klass: -> (singleton(Count) | singleton(Post))
end

module Wide
  include Tabled

  def wide: -> singleton(Count)
end
```

## A module reopened between its including classes reads every including class

### update

```ruby
module Tabled
  def klass = self.class
end

class Post
  include Tabled
end

module Tabled
  def again = klass
  def label = klass.name
end

class Count
  include Tabled

  def c = again
end
```

### result

```rbs
class Count
  include Tabled

  def c: -> singleton(Count)
end

class Post
  include Tabled
end

module Tabled
  def klass: -> (singleton(Count) | singleton(Post))
  def again: -> (singleton(Count) | singleton(Post))
  def label: -> String?
end
```

## A method Class declares answers a call on self.class in a module

### update

```ruby
module Tagged
  def kind = self.class.name
  def tag = self.class.name.to_s.upcase
  def parents = self.class.ancestors
  def table = self.class.table
end

class Post
  include Tagged

  def self.table = :posts

  def t = tag
end
```

### result

```rbs
class Post
  include Tagged

  def self.table: -> :posts
  def t: -> String
end

module Tagged
  def kind: -> String?
  def tag: -> String
  def parents: -> Array[Module]
  def table: -> :posts
end
```

## A module nothing mixes in reads some Class

### update

```ruby
module Lonely
  def klass = self.class
  def label = self.class.name
  def fresh = self.class.new
  def table = self.class.table
end
```

### result

```rbs
module Lonely
  def klass: -> Class
  def label: -> String?
  def fresh: -> untyped
  def table: -> untyped
end
```

## A class that extends the module reads Class

### update

```ruby
module Finder
  def who = self.class
end

class Post
  extend Finder

  def self.z = who
end
```

### result

```rbs
module Finder
  def who: -> singleton(Class)
end

class Post
  extend Finder

  def self.z: -> singleton(Class)
end
```

## A default argument reads self.class of the including class

### update

```ruby
module Scoped
  def rows(scope: self.class) = scope.table
  def first_row(scope = self.class) = scope.table
  def kind(scope: self.class) = scope
end

class Post
  include Scoped

  def self.table = :posts

  def r = rows
  def f = first_row
end

class Count
  include Scoped

  def self.table = 1

  def r = rows
  def k = kind
end
```

### result

```rbs
class Count
  include Scoped

  def self.table: -> 1
  def r: -> 1
  def k: -> singleton(Count)
end

class Post
  include Scoped

  def self.table: -> :posts
  def r: -> :posts
  def f: -> :posts
end

module Scoped
  def rows: (?scope: (singleton(Count) | singleton(Post))) -> (1 | :posts)
  def first_row: (?(singleton(Count) | singleton(Post)) scope) -> (1 | :posts)
  def kind: (?scope: (singleton(Count) | singleton(Post))) -> (singleton(Count) | singleton(Post))
end
```

## A module passes self.class as an argument with the classes that include it

### update

```ruby
module Counted
  def bump = Registry.note(self.class)
end

class Registry
  def self.note(klass) = klass.name
end

class Post
  include Counted
end

class Count
  include Counted
end
```

### result

```rbs
class Count
  include Counted
end

module Counted
  def bump: -> String?
end

class Post
  include Counted
end

class Registry
  def self.note: ((singleton(Count) | singleton(Post)) klass) -> String?
end
```
