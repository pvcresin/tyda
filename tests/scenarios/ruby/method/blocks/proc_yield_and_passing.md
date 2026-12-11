# Ruby / Method / Blocks / Proc Yield And Passing

## then chaining with arithmetic

### update

```ruby
def test_then_chain
  "42".then { |s| s.to_i }.then { |n| n * 2 }
end
```

### result

```rbs
class Object < BasicObject
  def test_then_chain: -> Integer
end
```

## Lambda with params and call

### update

```ruby
def test_lambda_param_call
  f = -> (x) { x + 1 }
  f.call(10)
end
```

### result

```rbs
class Object < BasicObject
  def test_lambda_param_call: -> Integer
end
```

## Proc.new with params and call

### update

```ruby
def test_proc_new_param_call
  p = Proc.new { |x| x.to_s }
  p.call(42)
end
```

### result

```rbs
class Object < BasicObject
  def test_proc_new_param_call: -> String
end
```

## Stored lambda with call

### update

```ruby
def test_stored_lambda_call
  doubler = -> (n) { n * 2 }
  result = doubler.call(5)
  result
end
```

### result

```rbs
class Object < BasicObject
  def test_stored_lambda_call: -> Integer
end
```

## yield returns untyped

### update

```ruby
def test_yield_returns_untyped = yield 1
```

### result

```rbs
class Object < BasicObject
  def test_yield_returns_untyped: [R] { (Integer) -> R } -> R
end
```

## yield with subsequent return value

### update

```ruby
def test_yield_then_value
  yield 1
  42
end
```

### result

```rbs
class Object < BasicObject
  def test_yield_then_value: { (Integer) -> untyped } -> 42
end
```

## &block parameter with call

### update

```ruby
def test_block_param_call(&block) = block.call(42)
```

### result

```rbs
class Object < BasicObject
  def test_block_param_call: [R] { (Integer) -> R } -> R
end
```

## &block call uses call-site return

### update

```ruby
def apply_value(&block) = block.call(1)

def use_apply_value = apply_value { |value| value.to_s }
```

### result

```rbs
class Object < BasicObject
  def apply_value: [R] { (Integer) -> R } -> R
  def use_apply_value: -> String
end
```

## &block call keeps multiple parameters

### update

```ruby
def build_pair(&block) = block.call("a", 1)

def use_build_pair = build_pair { |name, count| [name, count] }
```

### result

```rbs
class Object < BasicObject
  def build_pair: [R] { (String, Integer) -> R } -> R
  def use_build_pair: -> ["a", 1]
end
```

## &block aliases call

### update

```ruby
def apply_index(&block) = block[1]

def use_apply_index = apply_index { |value| value.to_s }

def apply_yield(&block) = block.yield(:ok)

def use_apply_yield = apply_yield { |value| value.to_s }
```

### result

```rbs
class Object < BasicObject
  def apply_index: [R] { (Integer) -> R } -> R
  def use_apply_index: -> String
  def apply_yield: [R] { (Symbol) -> R } -> R
  def use_apply_yield: -> String
end
```

## &block call merges branch arguments

### update

```ruby
def choose_value(flag, &block)
  if flag
    block.call(:left)
  else
    block.call(:right)
  end
end

def use_choose_value = choose_value(true) { |value| value.to_s }
```

### result

```rbs
class Object < BasicObject
  def choose_value: [R] (bool flag) { (Symbol) -> R } -> R
  def use_choose_value: -> String
end
```

## Pass Proc with block variable

### update

```ruby
def test_proc_variable_pass
  transformer = -> (x) { x.to_s }
  [1, 2, 3].map(&transformer)
end
```

### result

```rbs
class Object < BasicObject
  def test_proc_variable_pass: -> Array[String]
end
```

## reduce without initial value

### update

```ruby
def test_reduce_no_init = [1, 2, 3].reduce { |sum, x| sum + x }
```

### result

```rbs
class Object < BasicObject
  def test_reduce_no_init: -> Integer
end
```

## Pass method reference with &method(:name)

### update

```ruby
def test_method_ref = [1, 2, 3].map(&method(:to_s))
```

### result

```rbs
class Object < BasicObject
  def test_method_ref: -> Array[String]
end
```

## Method object call resolves project method

### update

```ruby
class Worker
  def normalize(value) = value.to_s
  def identity(value) = value
  def direct = method(:normalize).call(1)
  def via_proc = method(:normalize).to_proc.call(:name)
  def passthrough = method(:identity).call(:ok)
end
```

### result

```rbs
class Worker
  def normalize: (untyped value) -> untyped
  def identity: [V] (V value) -> V
  def direct: -> String
  def via_proc: -> String
  def passthrough: -> :ok
end
```

## Method object as enumerable block

### update

```ruby
class Worker
  def normalize(value) = value.to_s
  def build(value) = [value, value.to_s]
  def values = [1, "x"].map(&method(:normalize))
  def pairs = [1, nil].filter_map(&method(:build))
end
```

### result

```rbs
class Worker
  def normalize: (untyped value) -> untyped
  def build: (untyped value) -> [untyped, untyped]
  def values: -> Array[String]
  def pairs: -> Array[[1?, String]]
end
```

## Explicit receiver method object

### update

```ruby
class Formatter
  def self.render(value) = value.to_s
  def label(value) = value.to_s
end

class Caller
  def class_values = [1, :x].map(&Formatter.method(:render))

  def instance_value
    formatter = Formatter.new
    formatter.public_method(:label).call(:ok)
  end
end
```

### result

```rbs
class Caller
  def class_values: -> Array[String]
  def instance_value: -> String
end

class Formatter
  def self.render: (untyped value) -> untyped
  def label: (untyped value) -> untyped
end
```

## Method object block destructures hash entries

### update

```ruby
class Builder
  def join_pair(key, value) = "#{key}:#{value}"
  def rows = { a: 1, b: 2 }.map(&method(:join_pair))
end
```

### result

```rbs
class Builder
  def join_pair: (untyped key, untyped value) -> String
  def rows: -> Array[String]
end
```

## Pass lambda and proc values as blocks

### update

```ruby
class BlockRunner
  def run(&block) = block.call(1)
  def via_lambda = run(&->(value) { value.to_s })
  def via_identity_lambda = run(&->(value) { value })

  def via_proc
    callback = Proc.new { |value| value.to_s }
    run(&callback)
  end

  def via_identity_proc
    callback = Proc.new { |value| value }
    run(&callback)
  end
end

class UntypedBlockRunner
  def run(&block) = block.call(1)
  def via_untyped_callback(callback) = run(&callback)
end

class ArityMismatchBlockRunner
  def run(&block) = block.call(1)
  def via_lambda = run(&->(left, right) { left })
end
```

### result

```rbs
class ArityMismatchBlockRunner
  def run: [R] { (Integer) -> R } -> R
  def via_lambda: -> untyped
end

class BlockRunner
  def run: [R] { (Integer) -> R } -> R
  def via_lambda: -> String
  def via_identity_lambda: -> 1
  def via_proc: -> String
  def via_identity_proc: -> 1
end

class UntypedBlockRunner
  def run: [R] { (Integer) -> R } -> R
  def via_untyped_callback: (untyped callback) -> untyped
end
```

## Method object to_proc forwards a callback block

### update

```ruby
def method_object_map = [1, 2].method(:map).to_proc.call { |value| value.to_s }
def method_object_map_without_block = [1, 2].method(:map).to_proc.call
```

### result

```rbs
class Object < BasicObject
  def method_object_map: -> Array[String]
  def method_object_map_without_block: -> Enumerator[1 | 2, Array[untyped]]
end
```

## then/yield_self method block receives receiver

### update

```ruby
class Worker
  def identity(value) = value

  def via_symbol = [1, 2].then(&:itself)
  def via_method = [1, 2].yield_self(&method(:identity))

  def via_local
    block = method(:identity)
    { name: "item" }.then(&block)
  end
end

class Converter
  def self.wrap(value) = [value, value]
end

class Caller
  def converted = :ok.yield_self(&Converter.method(:wrap))
end
```

### result

```rbs
class Caller
  def converted: -> [:ok, :ok]
end

class Converter
  def self.wrap: [V] (V value) -> [V, V]
end

class Worker
  def identity: [V] (V value) -> V
  def via_symbol: -> [1, 2]
  def via_method: -> [1, 2]
  def via_local: -> { name: "item" }
end
```

## A return guard narrows a value before yielding

### update

```ruby
class YieldGuardValue
  def read = "ok"
end

class YieldGuard
  def with_value(condition)
    value = condition ? YieldGuardValue.new : nil
    return unless value
    yield value
  end

  def with_optional_value(condition)
    value = condition ? YieldGuardValue.new : nil
    yield value
  end
end

class YieldGuardCaller
  def read_value = YieldGuard.new.with_value(true) { |value| value.read }
end
```

### result

```rbs
class YieldGuard
  def with_value: [R] (bool condition) { (YieldGuardValue) -> R } -> R?
  def with_optional_value: [R] (untyped condition) { (YieldGuardValue?) -> R } -> R
end

class YieldGuardCaller
  def read_value: -> "ok"?
end

class YieldGuardValue
  def read: -> "ok"
end
```

## Yielded values include assignments from continuing branches

### update

```ruby
class BranchYield
  def each_data(filename)
    data = "body"
    if filename == ""
      return
    elsif filename
      data = { name: filename }
    end
    yield data
  end
end
```

### result

```rbs
class BranchYield
  def each_data: [R] (untyped filename) { ((String | { name: untyped })) -> R } -> R?
end
```

## Substitute call arguments into source yield types

```yaml
known_issue: true
```

### update

```ruby
class PairSource
  def each_pair(left, right)
    yield left, right
  end
end

class PairSourceCaller
  def read = PairSource.new.each_pair("name", 1) { |name, count| [name.upcase, count.to_s] }

  def assigned_name
    name = nil
    PairSource.new.each_pair("name", 1) { |value, _count| name = value }
    name
  end
end

class WhileYieldSource
  def each_value(value)
    current = value
    while current
      yield current
      current = nil
    end
  end
end

class WhileYieldCaller
  def assigned_value
    value = nil
    WhileYieldSource.new.each_value(:item) { |item| value = item; nil }
    value
  end

  def nullable_downcase
    WhileYieldSource.new.each_value(maybe_string) { |value| value.downcase }
  end
end
```

```rbs
class Object
  def maybe_string: -> String?
end
```

### result

```rbs
class PairSource
  def each_pair: [L, Ri, Re] (L left, Ri right) { (L, Ri) -> Re } -> Re
end

class PairSourceCaller
  def read: -> [String, String]
  def assigned_name: -> "name"
end

class WhileYieldCaller
  def assigned_value: -> (:item)?
  def nullable_downcase: -> nil
end

class WhileYieldSource
  def each_value: ((String | Symbol)? value) { ((String | Symbol)) -> String? } -> nil
end
```

## Block passed through to a block.call method keeps the call-site return

### update

```ruby
class Runner
  def run(&block) = invoke(&block)
  def invoke(&block) = block.call(1.0)
end

class RunnerUser
  def value = Runner.new.run { |n| "s" }
end
```

### result

```rbs
class Runner
  def run: [R] { (Float) -> R } -> R
  def invoke: [R] { (Float) -> R } -> R
end

class RunnerUser
  def value: -> "s"
end
```

## A block param yielded from a later singleton method keeps the owner class

### update

```ruby
class LaterSetup
  def self.setup
    yield instance
  end

  def self.instance = new
end

class SetupUser
  def run = LaterSetup.setup { |setup| setup }
end
```

### result

```rbs
class LaterSetup
  def self.setup: [R] { (LaterSetup) -> R } -> R
  def self.instance: -> LaterSetup
end

class SetupUser
  def run: -> LaterSetup
end
```

## A block passed on to a receiver call takes the block parameters of that call

```yaml
known_issue: true
```

### update

```ruby
module Opener
  def self.open_file(path, flags, &block)
    File.open(path, flags, &block)
  end
end

class Helper
  def run
    yield 1.5
  end
end

class Reader
  def first_line(path)
    Opener.open_file(path, "r") { |file| file.readline }
  end

  def parts(path)
    Opener.open_file(path, "r") do |file|
      file.readline.split("\0")
    rescue EOFError
      []
    end
  end

  def each_index(&block)
    [1, 2].each_with_index(&block)
  end

  def helped(&block)
    Helper.new.run(&block)
  end

  def rounded = helped { |value| value.round }

  def tapped(value, &block)
    text = value.to_s
    text.tap(&block)
  end

  def tap_text = tapped(1) { |text| text.upcase }

  def unknown(path, &block)
    Zip::File.open(path, &block)
  end
end
```

### result

```rbs
class Helper
  def run: [R] { (Float) -> R } -> R
end

module Opener
  def self.open_file: [R] (untyped path, String flags) ?{ (File) -> R } -> (File | R)
end

class Reader
  def first_line: (untyped path) -> String
  def parts: (untyped path) -> Array[String]
  def each_index: ?{ (Integer, Integer) -> untyped } -> ([1, 2] | Enumerator[[1 | 2, Integer], [1, 2]])
  def helped: [R] { (Float) -> R } -> R
  def rounded: -> Integer
  def tapped: (Integer value) { (String) -> String } -> String
  def tap_text: -> String
  def unknown: (untyped path) ?{ (?) -> untyped } -> untyped
end
```
