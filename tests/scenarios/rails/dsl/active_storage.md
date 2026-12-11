# Rails / DSL / Active Storage

## Generate attachment accessors

```yaml
known_issue: true
```

### update

```ruby
class Post
  has_one_attached :avatar
  has_many_attached :photos
end
```

### result

```rbs
class Post
  def avatar: -> ActiveStorage::Attached::One
  def avatar=: (untyped avatar) -> untyped
  def photos: -> ActiveStorage::Attached::Many
  def photos=: (untyped photos) -> untyped
end
```
