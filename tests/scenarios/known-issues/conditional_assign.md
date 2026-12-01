# Known Issues / Conditional Assign

## Attribute ||= drops a reader defined later

### update

```ruby
class Post
  def fill_visibility
    self.visibility ||= :public
  end

  #: -> String?
  def visibility = nil

  #: (String | Symbol) -> void
  def visibility=(value); end
end
```

### result

```rbs
class Post
  def fill_visibility: -> (String | :public)
  def visibility: -> String?
  def visibility=: ((String | Symbol) value) -> void
end
```
