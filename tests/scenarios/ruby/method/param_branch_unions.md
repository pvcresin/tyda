# Ruby / Method / Parameter Branch Unions

## A branch that returns an untyped parameter keeps it in the union

### update

```ruby
class Guards
  def default_when_absent(x)
    return 0 unless x
    x
  end

  def ternary_default(x)
    x.nil? ? 0 : x
  end

  def or_default(flag)
    if flag
      "value"
    else
      0
    end
  end
end
```

### result

```rbs
class Guards
  def default_when_absent: (untyped x) -> untyped
  def ternary_default: (untyped x) -> untyped
  def or_default: (untyped flag) -> (0 | "value")
end
```

## An argument that may be an untyped value or nil stays untyped

```yaml
known_issue: true
```

### update

```ruby
class OptionalUntypedArgument
  def positional(x)
    take(x ? x : nil)
  end

  def keyword(x)
    take_keyword(project: x || nil)
  end

  def take(project) = project
  def take_keyword(project:) = project
end
```

### result

```rbs
class OptionalUntypedArgument
  def positional: (untyped x) -> untyped
  def keyword: (untyped x) -> untyped
  def take: [P] (P project) -> P
  def take_keyword: [P] (project: P) -> P
end
```

## An argument union with an untyped arm keeps the parameter untyped

```ruby
class UnionArgTarget
  def detail = 1
end

class UnionArgCaller
  def run(flag)
    value = flag ? UnionArgTarget.new : Hash.new.fetch(:a)
    accept(value)
  end

  def accept(value)
    value.other
  end
end
```

### result

```rbs
class UnionArgCaller
  def run: (untyped flag) -> untyped
  def accept: (untyped value) -> untyped
end

class UnionArgTarget
  def detail: -> 1
end
```

## A call in an unreachable branch adds nothing to the parameter

```yaml
known_issue: true
```

### update

```ruby
class UnreachableArgument
  def run
    value = nil
    take(value) if value
  end

  def mixed
    value = nil
    take_mixed(value) if value
    take_mixed("text")
  end

  def take(value) = value
  def take_mixed(value) = value
end
```

### result

```rbs
class UnreachableArgument
  def run: -> nil
  def mixed: -> "text"
  def take: [V] (V value) -> V
  def take_mixed: [V] (V value) -> V
end
```

## A guard on an unknown class does not keep the class of an earlier guard

### update

```ruby
class Gantt
  def versions = Version.where(id: 1)

  def relations(issue) = issue.id

  def task(object)
    label = "version" if object.is_a?(Version)
    relations(object) if object.is_a?(Issue)
    label
  end
end
```

### result

```rbs
class Gantt
  def versions: -> untyped
  def relations: (untyped issue) -> untyped
  def task: (untyped object) -> "version"?
end
```

## Calls from one method with a known and an unknown argument keep the parameter untyped

### update

```ruby
class MembersHelper
  def data(members:, invited:)
    {
      user: list_data(members),
      invite: list_data(invited.nil? ? [] : invited)
    }
  end

  def list_data(members) = members.size
end
```

### result

```rbs
class MembersHelper
  def data: (members: untyped, invited: untyped) -> { user: untyped, invite: untyped }
  def list_data: (untyped members) -> untyped
end
```

## A variable a loop reassigns from an unknown call stays untyped

### update

```ruby
class Extractor
  def parse(file)
    current = data = nil
    file.each do |line|
      if section_name
        if current && data && allowed?(current)
          data = nil
        end
        current = section_name
      end
    end
    allowed?(current) if current
  end

  def allowed?(section) = section.size > 1
end
```

### result

```rbs
class Extractor
  def parse: (untyped file) -> untyped
  def allowed?: (untyped section) -> untyped
end
```
