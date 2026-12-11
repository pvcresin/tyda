# Ruby / Method / Keyword Args

## Required keyword arg

```yaml
known_issue: true
```

### update

```ruby
def foo(x:) = x
foo(x: "hello")
```

### result

```rbs
class Object < BasicObject
  def foo: [X] (x: X) -> X
end
```

## Optional keyword arg with default

### update

```ruby
def foo(x: 1) = x
```

### result

```rbs
class Object < BasicObject
  def foo: (?x: Integer) -> Integer
end
```

## Combine required and optional args

```yaml
known_issue: true
```

### update

```ruby
def foo(x:, y: 1) = x
foo(x: "hello")
```

### result

```rbs
class Object < BasicObject
  def foo: [X] (x: X, ?y: Integer) -> X
end
```

## Call overrides optional keyword arg

### update

```ruby
def foo(x: 1) = x
foo(x: "str")
```

### result

```rbs
class Object < BasicObject
  def foo: (?x: (Integer | String)) -> (String | 1)
end
```

## Keyword arg with no calls

```yaml
known_issue: true
```

### update

```ruby
def foo(x:, y: "default") = x
```

### result

```rbs
class Object < BasicObject
  def foo: [X] (x: X, ?y: String) -> X
end
```

## Double splat arg

### update

```ruby
def foo(**opts) = 42
```

### result

```rbs
class Object < BasicObject
  def foo: (**untyped opts) -> 42
end
```

## Forward a union of keyword records

### update

```ruby
class UnionRecordKeywordSplat
  def target(req:, **rest) = [req, rest]
  def forward(options) = target(req: options[:req], **options)
  def select(flag) = flag ? { req: "a", left: 1 } : { req: "b", right: "x" }
  def call(flag) = forward(select(flag))
end
```

### result

```rbs
class UnionRecordKeywordSplat
  def target: (req: String, **(Integer | String) rest) -> [String, { left: Integer } | { right: String }]
  def forward: (({ req: String, left: Integer } | { req: String, right: String }) options) -> [String, { left: Integer } | { right: String }]
  def select: (untyped flag) -> ({ req: "a", left: 1 } | { req: "b", right: "x" })
  def call: (untyped flag) -> [String, { left: Integer } | { right: String }]
end
```

## `**nil` rejects keyword args

### update

```ruby
def no_keywords(**nil) = 1
```

### result

```rbs
class Object < BasicObject
  def no_keywords: -> 1
end
```

## Infer return type from keyword arg

```yaml
known_issue: true
```

### update

```ruby
def foo(name:, age: 0) = name
foo(name: "Alice", age: 30)
```

### result

```rbs
class Object < BasicObject
  def foo: [N] (name: N, ?age: Integer) -> N
end
```

## `**opts` enters scope as Hash[Symbol, untyped]

### update

```ruby
class A
  def self.opts(**opts) = opts
  def self.keys(**opts) = opts.keys
end
```

### result

```rbs
class A
  def self.opts: (**untyped opts) -> Hash[Symbol, untyped]
  def self.keys: (**untyped opts) -> Array[Symbol]
end
```

## Keyword rest values flow through nested forwarding

### update

```ruby
class KeywordRestForwarding
  def target(**options) = options
  def forward(**kwargs) = target(**kwargs)
end
KeywordRestForwarding.new.forward(extra: 1)
```

### result

```rbs
class KeywordRestForwarding
  def target: (**Integer options) -> { extra: 1 }
  def forward: (**Integer kwargs) -> { extra: 1 }
end
```

## Static keyword splat

### update

```ruby
def build(name:, count:) = [name, count]

def build_from_literal
  build(**{ name: "entry", count: 1 })
end

def build_from_local
  options = { name: "entry", count: 1 }
  build(**options)
end

def build_with_override
  options = { name: "entry" }
  build(**options, count: 1)
end

def build_from_merge
  options = { name: "entry" }
  build(**options.merge(count: 1))
end
```

### result

```rbs
class Object < BasicObject
  def build: (name: String, count: Integer) -> [String, Integer]
  def build_from_literal: -> [String, Integer]
  def build_from_local: -> [String, Integer]
  def build_with_override: -> [String, Integer]
  def build_from_merge: -> [String, Integer]
end
```

## Deferred record keyword splat resolves at the call site

### update

```ruby
class DeferredRecordKeywordSplat
  def target(value:, **extras) = [value, extras]
  def forward(options) = target(value: options[:value], **options)
  def call = forward({ value: "x", flag: true })
end
```

### result

```rbs
class DeferredRecordKeywordSplat
  def target: (value: String, **bool extras) -> [String, { flag: bool }]
  def forward: ({ value: String, flag: bool } options) -> [String, { flag: bool }]
  def call: -> [String, { flag: bool }]
end
```

## Static keyword splat reaches super

### update

```ruby
class Parent
  attr_reader :name, :count

  def initialize(name:, count:)
    @name = name
    @count = count
  end
end

class Child < Parent
  def initialize(name:, count:)
    options = { name:, count: }
    super(**options)
  end
end

def child_values
  child = Child.new(name: "entry", count: 1)
  [child.name, child.count]
end
```

### result

```rbs
class Child < Parent
  def initialize: (name: String, count: Integer) -> void
end

class Object < BasicObject
  def child_values: -> [String, Integer]
end

class Parent
  def name: -> String
  def count: -> Integer
  def initialize: (name: String, count: Integer) -> void
end
```

## Keyword splat widens the optional parameter

### update

```ruby
def foo(check: false) = nil

opt = { check: 1 }
foo(**opt)

def earlier(check: false) = nil
earlier(**later)
later = { check: "assigned after the call" }
```

### result

```rbs
class Object < BasicObject
  def foo: (?check: (Integer | bool)) -> nil
  def earlier: (?check: bool) -> nil
end
```

## Read a keyword rest value from caller record variants

```ruby
class KeywordRestReadFromRecordVariants
  def target(**rest) = rest[:value]
  def forward(options) = target(**options)
  def call(flag) = forward(flag ? { value: "x", left: true } : { value: "y", right: 1 })
end
```

### result

```rbs
class KeywordRestReadFromRecordVariants
  def target: (**(Integer | String | bool) rest) -> String
  def forward: (({ value: String, left: bool } | { value: String, right: Integer }) options) -> String
  def call: (untyped flag) -> String
end
```

## Dynamic hash branch keeps keyword splat values unknown

```ruby
class DynamicHashKeywordSplatUnion
  def target(**rest) = rest[:left]
  def call(flag) = target(**(flag ? { left: 1 } : Hash.new))
end
```

### result

```rbs
class DynamicHashKeywordSplatUnion
  def target: (**untyped rest) -> untyped
  def call: (untyped flag) -> untyped
end
```

## Preserve Hash method signatures after dynamic keyword splats

```ruby
class DynamicHashKeywordSplatCollections
  def collections(**rest) = [rest.keys, rest.values, rest.to_a, rest.entries, rest.to_h, rest.invert]
  def call(flag) = collections(**(flag ? { left: 1 } : Hash.new))
end
```

### result

```rbs
class DynamicHashKeywordSplatCollections
  def collections: (**untyped rest) -> [Array[Symbol], Array[untyped], Array[[Symbol, untyped]], Array[[Symbol, untyped]], Hash[Symbol, untyped], Hash[untyped, Symbol]]
  def call: (untyped flag) -> [Array[Symbol], Array[untyped], Array[[Symbol, untyped]], Array[[Symbol, untyped]], Hash[Symbol, untyped], Hash[untyped, Symbol]]
end
```

## Preserve known keys beside untyped record values

```ruby
class KeywordRestReadWithUntypedSibling
  def target(**rest) = rest[:value]
  def call = target(**{ value: "known", other: eval("true") })
end
```

### result

```rbs
class KeywordRestReadWithUntypedSibling
  def target: (**untyped rest) -> "known"
  def call: -> "known"
end
```

## Read a keyword rest value after multiple forwarding hops

```ruby
class KeywordRestReadAfterTwoHops
  def target(**rest) = rest[:value]
  def forward(options) = target(**options)
  def forward_again(options) = forward(options)
  def call(flag) = forward_again(flag ? { value: "x", left: true } : { value: "y", right: 1 })
end
```

### result

```rbs
class KeywordRestReadAfterTwoHops
  def target: (**(Integer | String | bool) rest) -> String
  def forward: (({ value: String, left: bool } | { value: String, right: Integer }) options) -> String
  def forward_again: (({ value: String, left: bool } | { value: String, right: Integer }) options) -> String
  def call: (untyped flag) -> String
end
```

## Read an optional key from a keyword rest record union

```ruby
class KeywordRestReadWithEmptyRecord
  def target(**rest) = rest[:only]
  def call(flag) = target(**(flag ? { only: 1 } : {}))
end
```

### result

```rbs
class KeywordRestReadWithEmptyRecord
  def target: (**Integer rest) -> 1?
  def call: (untyped flag) -> 1?
end
```

## Treat nil keyword splats as empty keyword arguments

```ruby
class KeywordRestReadWithNilSplatBranch
  def target(**rest) = rest[:value]
  def call(flag) = target(**(flag ? { value: "known", left: true } : nil))
end
```

### result

```rbs
class KeywordRestReadWithNilSplatBranch
  def target: (**(String | bool) rest) -> "known"?
  def call: (untyped flag) -> "known"?
end
```

## Read from a method called with nil keyword splat

```ruby
class KeywordRestReadFromNilSplat
  def target(**rest) = rest[:value]
  def call = target(**nil)
end
```

### result

```rbs
class KeywordRestReadFromNilSplat
  def target: (**untyped rest) -> nil
  def call: -> nil
end
```

## Fetch a keyword rest value from caller record variants

```ruby
class KeywordRestFetchFromRecordVariants
  def target(**rest) = rest.fetch(:value)
  def forward(options) = target(**options)
  def call(flag) = forward(flag ? { value: "x", left: true } : { value: "y", right: 1 })
end
```

### result

```rbs
class KeywordRestFetchFromRecordVariants
  def target: (**(Integer | String | bool) rest) -> String
  def forward: (({ value: String, left: bool } | { value: String, right: Integer }) options) -> String
  def call: (untyped flag) -> String
end
```

## Use the fetch fallback for missing keyword rest keys

```ruby
class KeywordRestFetchWithMissingKey
  def target(**rest) = rest.fetch(:value, "fallback")
  def call(flag) = target(**(flag ? { value: 1 } : {}))
end
```

### result

```rbs
class KeywordRestFetchWithMissingKey
  def target: (**Integer rest) -> (1 | "fallback")
  def call: (untyped flag) -> (1 | "fallback")
end
```

## Infer no normal return when fetch has no key or fallback

```ruby
class KeywordRestFetchMissingKey
  def target(**rest) = rest.fetch(:missing)
  def call = target(**{ present: true })
  def literal = {}.fetch(:missing)
end
```

### result

```rbs
class KeywordRestFetchMissingKey
  def target: (**bool rest) -> bot
  def call: -> bot
  def literal: -> bot
end
```

## Keep keyword rest fetches unknown for dynamic hashes

```ruby
class KeywordRestFetchFromDynamicHash
  def target(**rest) = rest.fetch(:value, "fallback")
  def call(options) = target(**options)
end
```

### result

```rbs
class KeywordRestFetchFromDynamicHash
  def target: (**untyped rest) -> untyped
  def call: (untyped options) -> untyped
end
```

## Use a fetch block only for missing keyword rest keys

```ruby
class KeywordRestFetchWithBlock
  def target(**rest) = rest.fetch(:value) { |key| key.to_s }
  def call(flag) = target(**(flag ? { value: 1, left: true } : { right: "x" }))
end
```

### result

```rbs
class KeywordRestFetchWithBlock
  def target: (**(Integer | String | bool) rest) -> (String | 1)
  def call: (untyped flag) -> (String | 1)
end
```

## Ignore a fetch block when a keyword rest fallback is given

```ruby
class KeywordRestFetchDefaultPrecedesBlock
  def target(**rest) = rest.fetch(:value, "fallback") { 0 }
  def call = target(**{ value: 1 })
end
```

### result

```rbs
class KeywordRestFetchDefaultPrecedesBlock
  def target: (**Integer rest) -> 1
  def call: -> 1
end
```

## Dig through a forwarded keyword rest record

```ruby
class KeywordRestDigFromRecordVariants
  def target(**rest) = rest.dig(:user, :name)
  def forward(options) = target(**options)
  def forward_again(options) = forward(options)
  def call(flag) = forward_again(flag ? { user: { name: "x", active: true } } : { user: { name: "y", count: 1 } })
end
```

### result

```rbs
class KeywordRestDigFromRecordVariants
  def target: (**({ name: String, active: bool } | { name: String, count: Integer }) rest) -> String
  def forward: (({ user: { name: String, active: bool } } | { user: { name: String, count: Integer } }) options) -> String
  def forward_again: (({ user: { name: String, active: bool } } | { user: { name: String, count: Integer } }) options) -> String
  def call: (untyped flag) -> String
end
```

## Keep nil when a nested dig key is absent

```ruby
class KeywordRestDigWithMissingNestedKey
  def target(**rest) = rest.dig(:user, :name)
  def call(flag) = target(**(flag ? { user: { name: "known" } } : { user: { active: true } }))
end
```

### result

```rbs
class KeywordRestDigWithMissingNestedKey
  def target: (**({ active: bool } | { name: String }) rest) -> "known"?
  def call: (untyped flag) -> "known"?
end
```

## Resolve deferred method returns inside fetch fallbacks

```ruby
class KeywordRestFetchWithDeferredFallback
  def fallback(value) = value
  def target(**rest) = rest.fetch(:value, fallback("known"))
  def call(flag) = target(**(flag ? { value: 1 } : {}))
end
```

### result

```rbs
class KeywordRestFetchWithDeferredFallback
  def fallback: [V] (V value) -> V
  def target: (**Integer rest) -> (1 | "known")
  def call: (untyped flag) -> (1 | "known")
end
```

## Fetch multiple values from caller keyword record variants

```ruby
class KeywordRestFetchValuesFromRecordVariants
  def target(**rest) = rest.fetch_values(:value, :label)
  def call(flag) = target(**(flag ? { value: 1, label: "a" } : { value: 2, label: "b" }))
end
```

### result

```rbs
class KeywordRestFetchValuesFromRecordVariants
  def target: (**(Integer | String) rest) -> [1 | 2, "a" | "b"]
  def call: (untyped flag) -> [1 | 2, "a" | "b"]
end
```

## Infer no normal return when fetch_values has a required missing key

```ruby
class KeywordRestFetchValuesMissingKey
  def target(**rest) = rest.fetch_values(:missing)
  def call = target(**{ present: true })
  def literal = {}.fetch_values(:missing)
end
```

### result

```rbs
class KeywordRestFetchValuesMissingKey
  def target: (**bool rest) -> bot
  def call: -> bot
  def literal: -> bot
end
```

## Use fetch_values block results for missing keyword rest keys

```ruby
class KeywordRestFetchValuesWithBlock
  def target(**rest) = rest.fetch_values(:value) { |key| key.to_s }
  def call(flag) = target(**(flag ? { value: 1 } : {}))
end
```

### result

```rbs
class KeywordRestFetchValuesWithBlock
  def target: (**Integer rest) -> [String | 1]
  def call: (untyped flag) -> [String | 1]
end
```

## Keep keyword rest values_at results tied to caller record variants

```ruby
class KeywordRestValuesAtRecordVariants
  def target(**rest) = rest.values_at(:left, :right)
  def call(flag) = target(**(flag ? { left: "x" } : { right: 1 }))
end
```

### result

```rbs
class KeywordRestValuesAtRecordVariants
  def target: (**(Integer | String) rest) -> ([nil, 1] | ["x", nil])
  def call: (untyped flag) -> ([nil, 1] | ["x", nil])
end
```

## Resolve keyword rest cardinality from caller records

```ruby
class KeywordRestStaticCardinality
  def fixed(**rest) = [rest.size, rest.length, rest.empty?]
  def varying(**rest) = [rest.size, rest.empty?]
  def uncalled(**rest) = [rest.size, rest.length, rest.empty?]
  def call(flag)
    [
      fixed(**(flag ? { left: "x", count: 1 } : { right: 2, enabled: true })),
      varying(**(flag ? { value: 1 } : {})),
    ]
  end
end
```

### result

```rbs
class KeywordRestStaticCardinality
  def fixed: (**(Integer | String | bool) rest) -> [2, 2, false]
  def varying: (**Integer rest) -> [0 | 1, bool]
  def uncalled: (**untyped rest) -> [Integer, Integer, bool]
  def call: (untyped flag) -> [[2, 2, false], [0 | 1, bool]]
end
```

## Resolve keyword rest collection methods from caller records

```ruby
class KeywordRestCollectionMethods
  def keys(**rest) = rest.keys
  def values(**rest) = rest.values
  def pairs(**rest) = rest.to_a
  def entries(**rest) = rest.entries
  def as_hash(**rest) = rest.to_h
  def inverted(**rest) = rest.invert
  def uncalled(**rest) = [rest.keys, rest.values, rest.to_a, rest.entries, rest.to_h, rest.invert]
  def empty_only(**rest) = [rest.keys, rest.values, rest.to_a, rest.entries, rest.to_h, rest.invert]
  def empty_call = empty_only(**{})
  def call(flag)
    input = flag ? { a: 1, b: "x" } : { a: 2, c: true }
    [
      keys(**input), values(**input), pairs(**input), entries(**input),
      as_hash(**input), inverted(**input),
    ]
  end
end
```

### result

```rbs
class KeywordRestCollectionMethods
  def keys: (**(Integer | String | bool) rest) -> Array[:a | :b | :c]
  def values: (**(Integer | String | bool) rest) -> Array[true | 1 | 2 | "x"]
  def pairs: (**(Integer | String | bool) rest) -> Array[[:a | :b | :c, true | 1 | 2 | "x"]]
  def entries: (**(Integer | String | bool) rest) -> Array[[:a | :b | :c, true | 1 | 2 | "x"]]
  def as_hash: (**(Integer | String | bool) rest) -> ({ a: 1, b: "x" } | { a: 2, c: true })
  def inverted: (**(Integer | String | bool) rest) -> Hash[true | 1 | 2 | "x", :a | :b | :c]
  def uncalled: (**untyped rest) -> [Array[Symbol], Array[untyped], Array[[Symbol, untyped]], Array[[Symbol, untyped]], Hash[Symbol, untyped], Hash[untyped, Symbol]]
  def empty_only: (**untyped rest) -> [Array[bot], Array[bot], Array[bot], Array[bot], {  }, Hash[bot, bot]]
  def empty_call: -> [Array[bot], Array[bot], Array[bot], Array[bot], {  }, Hash[bot, bot]]
  def call: (untyped flag) -> [Array[:a | :b | :c], Array[true | 1 | 2 | "x"], Array[[:a | :b | :c, true | 1 | 2 | "x"]], Array[[:a | :b | :c, true | 1 | 2 | "x"]], { a: 1, b: "x" } | { a: 2, c: true }, Hash[true | 1 | 2 | "x", :a | :b | :c]]
end
```

## Exclude explicit keywords from a named keyword rest

### update

```ruby
class ExplicitKeywordRest
  def collect(value:, **options) = options
  def call
    collect(value: "item", extra: 1)
    :done
  end
end
```

### result

```rbs
class ExplicitKeywordRest
  def collect: (value: String, **Integer options) -> { extra: 1 }
  def call: -> :done
end
```

## Merged hash splat passes each merged key its own value

```ruby
class MergedSplatAlert
  def initialize(title: nil, dismissible: true, alert_options: {})
    @dismissible = dismissible
    @alert_options = alert_options
  end
end

class MergedSplatDismissibleAlert < MergedSplatAlert
  def initialize(args = {})
    super(**args.merge(dismissible: true, alert_options: build(args[:alert_options])))
  end

  def build(options) = options&.dup || {}
end

MergedSplatAlert.new(dismissible: false, alert_options: { id: "x" })
```

### result

```rbs
class MergedSplatAlert
  def initialize: (?title: nil, ?dismissible: bool, ?alert_options: (Hash[untyped, untyped] | { id: String })) -> void
end

class MergedSplatDismissibleAlert < MergedSplatAlert
  def initialize: (?Hash[untyped, untyped] args) -> void
  def build: (untyped options) -> untyped
end
```

## Hash literal splat passes only its known keys

```yaml
known_issue: true
```

```ruby
class HashLiteralSplatTarget
  def initialize(title: nil, count: 0, flag: false)
  end
end

class HashLiteralSplatAfterUnknown < HashLiteralSplatTarget
  def initialize(args = {})
    super(**{ **args, count: 1.5, flag: "on" })
  end
end

class HashLiteralSplatBeforeUnknown < HashLiteralSplatTarget
  def initialize(args = {})
    super(**{ title: :early, **args })
  end
end

class HashLiteralSplatMergeOrder < HashLiteralSplatTarget
  def initialize(args = {})
    super(title: 1, **{ count: :base }.merge(args, { flag: nil }))
  end
end
```

### result

```rbs
class HashLiteralSplatAfterUnknown < HashLiteralSplatTarget
  def initialize: (?Hash[untyped, untyped] args) -> void
end

class HashLiteralSplatBeforeUnknown < HashLiteralSplatTarget
  def initialize: (?Hash[untyped, untyped] args) -> void
end

class HashLiteralSplatMergeOrder < HashLiteralSplatTarget
  def initialize: (?Hash[untyped, untyped] args) -> void
end

class HashLiteralSplatTarget
  def initialize: (?title: (Integer | Symbol)?, ?count: (Integer | Float | Symbol), ?flag: (String | bool)?) -> void
end
```

## Record keyword splat keeps each key's value

```ruby
class RecordSplatTarget
  def initialize(name: nil, size: 0, enabled: false)
  end
end

class RecordSplatChild < RecordSplatTarget
  def initialize
    options = { name: "entry", size: 2.5 }
    super(**options)
  end
end
```

### result

```rbs
class RecordSplatChild < RecordSplatTarget
  def initialize: -> void
end

class RecordSplatTarget
  def initialize: (?name: String?, ?size: (Integer | Float), ?enabled: bool) -> void
end
```

## Merged keys reach a forwarded keyword rest

```yaml
known_issue: true
```

```ruby
class MergedSplatKeywordRest
  def allowed?(subject, **opts) = opts[:scope]
  def check(subject, **opts) = allowed?(subject, **opts.merge(checked: false))
  def call = allowed?(:global, scope: :user)
end
```

### result

```rbs
class MergedSplatKeywordRest
  def allowed?: (Symbol subject, **(Symbol | bool) opts) -> (:user)?
  def check: (untyped subject, **untyped opts) -> untyped
  def call: -> (:user)?
end
```

## Merged hash read from a local keeps its merged keys

```yaml
known_issue: true
```

```ruby
class LocalMergedSplatTarget
  def initialize(title: nil, count: 0)
  end
end

class LocalMergedSplatChild < LocalMergedSplatTarget
  def initialize(args = {})
    options = args.merge(count: 1.5)
    super(**options)
  end
end
```

### result

```rbs
class LocalMergedSplatChild < LocalMergedSplatTarget
  def initialize: (?Hash[untyped, untyped] args) -> void
end

class LocalMergedSplatTarget
  def initialize: (?title: nil, ?count: (Integer | Float)) -> void
end
```
