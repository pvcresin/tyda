# Ruby / Method / Blocks / Block Parameters

## it parameter in Ruby 3.4+

### update

```ruby
def test_it_select = [1, 2, 3, 4, 5].select { it > 3 }
```

### result

```rbs
class Object < BasicObject
  def test_it_select: -> Array[1 | 2 | 3 | 4 | 5]
end
```

## it parameter in map

### update

```ruby
def test_it_map = [1, 2, 3].map { it.to_s }
```

### result

```rbs
class Object < BasicObject
  def test_it_map: -> Array[String]
end
```

## Numbered parameter _1

### update

```ruby
def test_numbered = [1, 2, 3].select { _1 > 2 }
```

### result

```rbs
class Object < BasicObject
  def test_numbered: -> Array[1 | 2 | 3]
end
```

## Numbered parameters _1 and _2 with hash

### update

```ruby
def test_numbered_hash = { a: 1, b: 2 }.each { puts "#{_1}: #{_2}" }
```

### result

```rbs
class Object < BasicObject
  def test_numbered_hash: -> { a: 1, b: 2 }
end
```

## Numbered parameters in reduce

### update

```ruby
def test_numbered_reduce = [1, 2, 3].reduce(0) { _1 + _2 }
```

### result

```rbs
class Object < BasicObject
  def test_numbered_reduce: -> Integer
end
```

## Block parameters are `untyped` when the receiver is unknown

### update

```ruby
class Pairs
  def labels(list)
    out = []
    list.select { out << _1.to_s }
    out
  end

  def picked(list)
    last = 0
    list.map { last = _1 }
    last
  end

  def names(list)
    out = []
    list.select { |name,| out << name }
    out
  end

  def rest(list)
    out = nil
    list.select { |*rest| out = rest }
    out
  end

  def options(list)
    out = nil
    list.select { |item, strict: true, **options, &callback| out = [item, strict, options, callback] }
    out
  end
end
```

### result

```rbs
class Pairs
  def labels: (untyped list) -> Array[untyped]
  def picked: (untyped list) -> untyped
  def names: (untyped list) -> Array[untyped]
  def rest: (untyped list) -> Array[untyped]?
  def options: (untyped list) -> [untyped, untyped, Hash[Symbol, untyped], untyped]?
end
```

## A block of a method defined later takes what that method yields

### update

```ruby
class User
  def use = Helper.run { |value| value.round }
  def pass = Helper.run { |value| sink(value) }
  def sink(x) = nil
  def store = Helper.run { |value| @stored = value }
  def stored = @stored
  def count = Helper.pair { |key, count| note(key); count }
  def note(text) = nil
  def unknown = Helper.missing { |value| drop(value) }
  def drop(x) = nil
  def other = drop(:a)
end

class Helper
  def self.run
    yield 1.5
  end

  def self.pair
    yield "k", 1
  end
end
```

### result

```rbs
class Helper
  def self.run: [R] { (Float) -> R } -> R
  def self.pair: [R] { (String, Integer) -> R } -> R
end

class User
  def use: -> Integer
  def pass: -> nil
  def sink: (Float x) -> nil
  def store: -> Float
  def stored: -> Float
  def count: -> 1
  def note: (String text) -> nil
  def unknown: -> untyped
  def drop: (Symbol x) -> nil
  def other: -> nil
end
```

## A block parameter of an unknown method keeps the parameter it is passed to `untyped`

### update

```ruby
class Target
  attr_reader :path

  def initialize(path)
    @path = path
  end
end

class Label
  def initialize(text)
    @text = text
  end
end

class Options
  def setup
    add_option("--target") { |value, _name| Target.new(value) }
    Target.new(nil)
  end

  def labels
    add_option("--label") { Label.new(_2) }
    Label.new("none")
  end
end
```

### result

```rbs
class Label
  def initialize: (untyped text) -> void
end

class Options
  def setup: -> Target
  def labels: -> Label
end

class Target
  def path: -> untyped
  def initialize: (untyped path) -> void
end
```

## Block parameters beside a keyword or block parameter take the yielded values

### update

```ruby
class Pairs
  def each_pair = yield(1, "a")

  def firsts
    found = []
    each_pair { found << _1 }
    found
  end

  def all
    out = nil
    each_pair { |*all, strict: true| out = [all, strict] }
    out
  end

  def labeled
    out = nil
    each_pair { |number, label = "z", strict: true, &callback| out = [number, label, strict, callback] }
    out
  end
end
```

### result

```rbs
class Pairs
  def each_pair: [R] { (Integer, String) -> R } -> R
  def firsts: -> Array[1]
  def all: -> [[1, "a"], true]
  def labeled: -> [1, "a", true, untyped]
end
```

## Numbered parameters in an `instance_exec` block take the arguments

### update

```ruby
class Runner
  def run(target)
    out = nil
    target.instance_exec(1, "a") { out = [_1, _2] }
    out
  end
end
```

### result

```rbs
class Runner
  def run: (untyped target) -> [1, "a"]?
end
```

## block local variable (`;`)

### update

```ruby
def block_local_shadow = [1, 2].map { |x; memo| memo = x.to_s; memo }
```

### result

```rbs
class Object < BasicObject
  def block_local_shadow: -> Array[String]
end
```

## destructuring block parameter

### update

```ruby
def destructured_pairs = [[1, "a"], [2, "b"]].map { |(n, s)| "#{n}:#{s}" }
```

### result

```rbs
class Object < BasicObject
  def destructured_pairs: -> Array["1:a" | "1:b" | "2:a" | "2:b"]
end
```

## nested destructuring block parameter

### update

```ruby
class A
  def nested_block_args
    [[1, [2, 3]]].map do |one, (two, (three, four))|
      [one, two, three, four]
    end
  end
end
```

### result

```rbs
class A
  def nested_block_args: -> Array[[1, 2, 3, nil]]
end
```

## destructuring block parameter with splat

### update

```ruby
class A
  def destructured_splat_block_arg
    [[1, 2, 3]].map do |(i, *args)|
      [i, args]
    end
  end
end
```

### result

```rbs
class A
  def destructured_splat_block_arg: -> Array[[1, [2, 3]]]
end
```

## block parameter tuple expansion with rest

### update

```ruby
class A
  def block_tuple_rest
    [[1, "x"]].map do |x, y, *z|
      [x, y, z]
    end
  end
end
```

### result

```rbs
class A
  def block_tuple_rest: -> Array[[1, "x", [ ]]]
end
```

## block parameter tuple expansion with trailing param

### update

```ruby
class A
  def block_tuple_trailing
    [[1, "x", :y]].map do |a, *b, c|
      [a, b, c]
    end
  end
end
```

### result

```rbs
class A
  def block_tuple_trailing: -> Array[[1, ["x"], :y]]
end
```

## optional block parameter uses default when tuple element is missing

### update

```ruby
class A
  def block_optional_default
    [[1], [1, 2]].map do |x, y = 0|
      [x, y]
    end
  end
end
```

### result

```rbs
class A
  def block_optional_default: -> Array[[1, 0 | 2]]
end
```

## optional block parameter keeps explicit nil

### update

```ruby
class A
  def block_optional_nil
    [[1, nil]].map do |x, y = 0|
      y
    end
  end
end
```

### result

```rbs
class A
  def block_optional_nil: -> Array[nil]
end
```

## optional block parameter with generic array expansion

### update

```ruby
class A
  #: -> Array[Integer]
  def numbers
    []
  end

  def block_optional_generic_array
    [numbers].map do |x, y = 0, *z|
      [x, y, z]
    end
  end
end
```

### result

```rbs
class A
  def numbers: -> Array[Integer]
  def block_optional_generic_array: -> Array[[Integer?, Integer, Array[Integer]]]
end
```

## optional block parameter with trailing param keeps tuple reservation

### update

```ruby
class A
  def block_optional_with_trailing
    [[1, :x], [1, 2, :x]].map do |a, b = 0, c|
      [a, b, c]
    end
  end
end
```

### result

```rbs
class A
  def block_optional_with_trailing: -> Array[[1, 0 | 2, :x]]
end
```

## trailing block parameter with generic array expansion

### update

```ruby
class A
  #: -> Array[Integer]
  def numbers
    []
  end

  def block_trailing_generic_array
    [numbers].map do |a, *b, c|
      [a, b, c]
    end
  end
end
```

### result

```rbs
class A
  def numbers: -> Array[Integer]
  def block_trailing_generic_array: -> Array[[Integer?, Array[Integer], Integer?]]
end
```

## `next` with value in `map`

### update

```ruby
def map_with_next = [1, 2, 3].map { |x| next x.to_s if x.even?; x }
```

### result

```rbs
class Object < BasicObject
  def map_with_next: -> Array[String | 1 | 3]
end
```

## `next` with multiple values in `map`

### update

```ruby
def map_with_next_multiple = [1].map { next 1, "two" }
```

### result

```rbs
class Object < BasicObject
  def map_with_next_multiple: -> Array[[1, "two"]]
end
```

## `break` in `each`

### update

```ruby
def each_with_break = [1, 2, 3].each { |x| break :done if x.even?; x }
```

### result

```rbs
class Object < BasicObject
  def each_with_break: -> (:done | [1, 2, 3])
end
```

## `break` in `map`

### update

```ruby
def map_with_break = [1, 2, 3].map { |x| break :done if x.even?; x.to_s }
```

### result

```rbs
class Object < BasicObject
  def map_with_break: -> (:done | Array[String])
end
```

## Block local variable does not affect outer local

### update

```ruby
def block_local_outer
  memo = :outer
  [1].each { |x; memo| memo = x.to_s }
  memo
end
```

### result

```rbs
class Object < BasicObject
  def block_local_outer: -> :outer
end
```

## Block arg shadowing does not affect outer local

### update

```ruby
class A
  def shadowed_block_arg
    arg = 123
    [1].each do |arg|
      arg.to_s
    end
    arg
  end
end
```

### result

```rbs
class A
  def shadowed_block_arg: -> 123
end
```

## `each` with `next`

### update

```ruby
def each_with_next = [1, 2, 3].each { |x| next if x.even?; x.to_s }
```

### result

```rbs
class Object < BasicObject
  def each_with_next: -> [1, 2, 3]
end
```

## it parameter in then

```yaml
known_issue: true
ruby_version: 3.3.0
```

### update

```ruby
def test_it_then = 42.then { it.to_s }
```

### result

```rbs
class Object < BasicObject
  def test_it_then: -> untyped
end
```

## block-dependent Enumerator#with_index chains

### update

```ruby
def map_pairs
  ["a", "b"].map.with_index { |value, index| [value, index] }
end

def map_hash
  Hash[["a", "b"].map.with_index { |value, index| [value, index] }]
end

def filter_map_pairs
  [1, nil, 2].filter_map.with_index { |value, index| value && [value, index] }
end

def flat_map_values
  ["a", "b"].flat_map.with_index { |value, index| [value, index] }
end
```

### result

```rbs
class Object < BasicObject
  def map_pairs: -> Array[["a" | "b", Integer]]
  def map_hash: -> Hash["a" | "b", Integer]
  def filter_map_pairs: -> Array[[1 | 2, Integer]]
  def flat_map_values: -> Array[Integer | "a" | "b"]
end
```

## Enumerator#with_index to_h chain keeps value type

### update

```ruby
def each_pairs
  ["a", "b"].each.with_index.to_h
end

def indexed_record_names
  [{ name: "one" }, { name: "two" }].each_with_index.to_h do |entry, index|
    [entry[:name], index]
  end
end
```

### result

```rbs
class Object < BasicObject
  def each_pairs: -> Hash["a" | "b", Integer]
  def indexed_record_names: -> Hash["one" | "two", Integer]
end
```

## Enumerator#with_index filter chain keeps receiver value type

### update

```ruby
def select_with_index
  [1, 2, 3].select.with_index { |value, index| index > 0 }
end

def reject_with_index
  [1, 2, 3].reject.with_index { |value, index| index.zero? }
end

def filter_with_index
  [1, 2, 3].filter.with_index { |value, index| index > 0 && value.odd? }
end

def find_all_with_index
  [1, 2, 3].find_all.with_index { |value, index| index > 0 && value.odd? }
end

def partition_with_index
  [1, 2, 3].partition.with_index { |_value, index| index > 0 }
end
```

### result

```rbs
class Object < BasicObject
  def select_with_index: -> Array[1 | 2 | 3]
  def reject_with_index: -> Array[1 | 2 | 3]
  def filter_with_index: -> Array[1 | 2 | 3]
  def find_all_with_index: -> Array[1 | 2 | 3]
  def partition_with_index: -> [Array[1 | 2 | 3], Array[1 | 2 | 3]]
end
```

## Enumerator#with_index sort_by chain keeps value type

### update

```ruby
def sort_by_with_index
  ["bb", "a"].sort_by.with_index { |value, index| [value.length, index] }
end
```

### result

```rbs
class Object < BasicObject
  def sort_by_with_index: -> Array["a" | "bb"]
end
```

## Enumerator#with_index map bang chain updates receiver

### update

```ruby
def map_in_place_with_index
  values = ["a", "bb"]
  result = values.map!.with_index { |value, index| value.length + index }
  [result, values]
end

def collect_in_place_with_index
  values = [1, 2]
  changed = values.collect!.with_index { |value, index| value.to_s + index.to_s }
  [changed, values]
end
```

### result

```rbs
class Object < BasicObject
  def map_in_place_with_index: -> [Array[Integer], Array[Integer]]
  def collect_in_place_with_index: -> [Array[String], Array[String]]
end
```

## it parameter stays untyped in Ruby 3.2

```yaml
ruby_version: 3.2.0
```

### update

```ruby
def stringify = [1].map { it.to_s }
```

### result

```rbs
class Object < BasicObject
  def stringify: -> Array[untyped]
end
```

## it parameter stays untyped in Ruby 3.3

```yaml
known_issue: true
ruby_version: 3.3.0
```

### update

```ruby
def stringify = [1].map { it.to_s }
```

### result

```rbs
class Object < BasicObject
  def stringify: -> Array[untyped]
end
```

## Record block return type for receiver method call site

### update

```ruby
class Processor
  def each_item
    yield "hello"
    yield "world"
  end

  def collect
    results = []
    each_item { |s| results << s.upcase }
    results
  end
end
```

### result

```rbs
class Processor
  def each_item: [R] { (String) -> R } -> R
  def collect: -> Array[String]
end
```

## Infer receiver method chain with block

### update

```ruby
class Batch
  def chain = [1, 2, 3].select { |x| x > 1 }.map { |x| x.to_f }
end
```

### result

```rbs
class Batch
  def chain: -> Array[Float]
end
```

## `proc` and `lambda` infer return through `.call`

### update

```ruby
class A
  def pl = ->(x) { x + 1 }.call(10)
  def pr = proc { |x| x + 1 }.call(10)
  def la = lambda { |x| x.to_s }.call(1)
  def pn = Proc.new { |x| x * 2 }.call(5)
end
```

### result

```rbs
class A
  def pl: -> Integer
  def pr: -> Integer
  def la: -> String
  def pn: -> Integer
end
```

## Hash iteration with a single parameter yields the pair

### update

```ruby
class Pairs
  def collect
    out = []
    { a: 1 }.each { |pair| out << pair }
    out
  end
end
```

### result

```rbs
class Pairs
  def collect: -> Array[[:a, 1]]
end
```

## Hash map with only _1 or it yields the pair

### update

```ruby
class Pairs
  def numbered = { a: 1 }.map { _1 }
  def implicit = { a: 1 }.map { it }
  def second = { a: 1 }.map { _2 }
end
```

### result

```rbs
class Pairs
  def numbered: -> Array[[:a, 1]]
  def implicit: -> Array[[:a, 1]]
  def second: -> Array[1]
end
```

## next inside a case arm joins the map result

### update

```ruby
class Labels
  def run
    [1, 2, 3].map do |x|
      case x
      when 1 then next :one
      when 2 then :two
      else "many"
      end
    end
  end
end
```

### result

```rbs
class Labels
  def run: -> Array["many" | :one | :two]
end
```

## Bare next joins nil into the map result

### update

```ruby
class Doubler
  def run = [1, nil].map { |x| next unless x; x * 2 }
end
```

### result

```rbs
class Doubler
  def run: -> Array[Integer?]
end
```

## Trailing comma block parameter takes the first yielded value

### update

```ruby
class Runner
  def pair
    yield 1, 2
  end

  def first
    pair { |x,| return x }
    nil
  end
end
```

### result

```rbs
class Runner
  def pair: [R] { (Integer, Integer) -> R } -> R
  def first: -> 1
end
```

## Block keyword default can call a method

### update

```ruby
class Runner
  def helper(a, b) = a
  def run = [1].each { |x: helper(1, 2)| x }
end
```

### result

```rbs
class Runner
  def helper: [A] (A a, Integer b) -> A
  def run: -> [1]
end
```

## Yielded tuple splats into several block parameters of a source method

### update

```ruby
class Pairs
  def each_pair
    yield [1, "x"]
  end

  def first_key = each_pair { |key, _value| key }
end
```

### result

```rbs
class Pairs
  def each_pair: [R] { ([Integer, String]) -> R } -> R
  def first_key: -> 1
end
```

## Bare break in a block makes a source yield method call nilable

### update

```ruby
class Runner
  def run
    yield 1
    "done"
  end

  def stop(flag) = run { |n| break if flag; n }
end
```

### result

```rbs
class Runner
  def run: { (Integer) -> 1 } -> "done"
  def stop: (untyped flag) -> "done"?
end
```

## A yield of a singleton method defined later in the class keeps its type

```ruby
class LaterSetup
  def self.setup
    yield instance
  end

  def self.instance = new
end
```

### result

```rbs
class LaterSetup
  def self.setup: [R] { (LaterSetup) -> R } -> R
  def self.instance: -> LaterSetup
end
```

## A lone splat block parameter keeps a yielded array whole

### update

```ruby
class LoneSplat
  def rows = [[1, "a"]].map { |*xs| xs }
  def pairs = { a: 1 }.map { |*xs| xs }
  def leading = [[1, "a"]].map { |n, *rest| rest }
end
```

### result

```rbs
class LoneSplat
  def rows: -> Array[[[1, "a"]]]
  def pairs: -> Array[[[:a, 1]]]
  def leading: -> Array[["a"]]
end
```

## Blocks that take an index enumerator's values separately

### update

```ruby
class IndexValues
  def mapped = %w[a].each_with_index.map { |s| s }
  def splatted = %w[a].each_with_index.map { |*values| values }
  def flat = %w[a].each_with_index.flat_map { |s| [s] }
  def counted = %w[a].each_with_index.count { |s| s.empty? }
  def keyed = %w[a].each_with_index.to_h { |s| [s, 1] }
  def with_offset = %w[a].each.with_index(1).map { |s| s }
  def lazy_mapped = %w[a].each_with_index.lazy.map { |s| s }.to_a
  def hash_pairs = { a: 1 }.each_with_index.map { |pair| pair }

  def stored
    pairs = %w[a].each_with_index
    pairs.map { |s| s }
  end
end
```

### result

```rbs
class IndexValues
  def mapped: -> Array["a"]
  def splatted: -> Array[["a", Integer]]
  def flat: -> Array["a"]
  def counted: -> Integer
  def keyed: -> Hash["a", 1]
  def with_offset: -> Array["a"]
  def lazy_mapped: -> Array["a"]
  def hash_pairs: -> Array[[:a, 1]]
  def stored: -> Array["a"]
end
```

## Blocks that take an index enumerator's values packed

### update

```ruby
class PackedIndexValues
  def selected = %w[a].each_with_index.select { |pair| pair }
  def found = %w[a].each_with_index.find { |pair| pair }
  def sorted = %w[a].each_with_index.sort_by { |pair| pair.last }
  def splatted = %w[a].each_with_index.select { |*values| values }
end
```

### result

```rbs
class PackedIndexValues
  def selected: -> Array[["a", Integer]]
  def found: -> ["a", Integer]?
  def sorted: -> Array[["a", Integer]]
  def splatted: -> Array[["a", Integer]]
end
```

## Enumerator each with a block returns the iteration result

### update

```ruby
class EnumeratorEach
  def indexed = %w[a].each_with_index.each { |s, i| s }
  def plain = %w[a].each.each { |s| s }
  def counted = 3.times.each { |i| i }
end
```

### result

```rbs
class EnumeratorEach
  def indexed: -> ["a"]
  def plain: -> ["a"]
  def counted: -> 3
end
```

## A block parameter that waits for a definition as a record key

### update

```ruby
class Badge
  PLACEHOLDERS = { "path" => :full_path, "sha" => ->(project) { project } }.freeze

  def build(url, project)
    Unknown::Replacer.replace(url) do |arg|
      action(PLACEHOLDERS[arg], project)
      label(PLACEHOLDERS[arg.to_s])
    end
  end

  def action(action, project) = nil
  def label(action) = nil
end
```

### result

```rbs
class Badge
  PLACEHOLDERS: { "path" => :full_path, "sha" => Proc }

  def build: (untyped url, untyped project) -> untyped
  def action: ((Symbol | Proc)? action, untyped project) -> nil
  def label: ((Symbol | Proc)? action) -> nil
end
```

## A block that returns a parameter of a method defined below

### update

```ruby
class Import
  def parse_file
    count = 0
    read_items { |row, i| count = i }
    count
  end

  def run
    read_items do |row, position|
      1
    end
  end

  def read_items
    i = 0
    read_rows do |row|
      i += 1
      yield row, i if block_given?
    end
  end
end
```

### result

```rbs
class Import
  def parse_file: -> Integer
  def run: -> untyped
  def read_items: ?{ (untyped, Integer) -> Integer } -> untyped
end
```
