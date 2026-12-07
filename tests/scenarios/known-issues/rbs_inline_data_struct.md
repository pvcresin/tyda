# Known Issues / RBS Inline Data and Struct

## Data.define member types from #: comments

### update

```ruby
Account = Data.define(
  :id,    #: Integer
  :email, #: String
)
```

### result

```rbs
class Account < Data
  def id: -> Integer
  def email: -> String
  def initialize: (id: Integer, email: String) -> void
  def self.members: -> Array[:email | :id]
  def with: (?id: Integer, ?email: String) -> Account
end
```

## Data.define with a block and member types

### update

```ruby
Coord = Data.define(
  :lat, #: Float
  :lng  #: Float
) do
  def pair = [lat, lng]
end
```

### result

```rbs
class Coord < Data
  def lat: -> Float
  def lng: -> Float
  def initialize: (lat: Float, lng: Float) -> void
  def self.members: -> Array[:lat | :lng]
  def with: (?lat: Float, ?lng: Float) -> Coord
  def pair: -> [Float, Float]
end
```

## Struct.new member types from #: comments

### update

```ruby
Account = Struct.new(
  :id,    #: Integer
  :email, #: String
)
```

### result

```rbs
class Account < Struct[Integer | String]
  def id: -> Integer
  def id=: (Integer id) -> Integer
  def email: -> String
  def email=: (String email) -> String
  def initialize: (Integer id, String email) -> void
  def self.members: -> Array[:email | :id]
end
```
