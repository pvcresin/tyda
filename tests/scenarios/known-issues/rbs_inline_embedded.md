# Known Issues / RBS Inline Embedded Declarations

## class-alias with an explicit class name

### update

```ruby
MyString = make_class #: class-alias String
```

### result

```rbs
class MyString = String
```
