# Rails / DSL / Action Controller Helpers

## Resolve controller built-ins through unknown gem ancestors

### update

```ruby
class Settings::SessionsController < Devise::SessionsController
  def show = t('hello')

  def info = request

  def messages = flash

  def link = url_for(controller: "users", action: "show")
end
```

### result

```rbs
class Settings::SessionsController < Devise::SessionsController
  def show: -> untyped
  def info: -> ActionDispatch::Request
  def messages: -> ActionDispatch::Flash::FlashHash
  def link: -> String
end
```

## Resolve doorkeeper filters on oauth controllers

### update

```ruby
class OAuth::TokensController < Doorkeeper::TokensController
  def check = valid_doorkeeper_token?
end
```

### result

```rbs
class OAuth::TokensController < Doorkeeper::TokensController
  def check: -> bool
end
```

## Translation helpers in view helper modules return untyped

### update

```ruby
module UsersHelper
  def user_label = t('users.label')
end
```

### result

```rbs
module UsersHelper
  def user_label: -> untyped
end
```

## Resolve view and route helpers in helper modules

### update

```ruby
module GroupsHelper
  def group_link(group) = link_to(group)

  def docs_url = help_page_path('user/groups')

  def allowed? = can?(:read_group)
end
```

### result

```rbs
module GroupsHelper
  def group_link: (untyped group) -> String
  def docs_url: -> String
  def allowed?: -> bool
end
```

## Resolve tag builder methods in helper modules

### update

```ruby
module TagsHelper
  def scoped_tag(scope) = tag.samp(scope)

  def translated_tag = tag.span(t('users.label'))

  def direct_tag = tag('p', 'content')
end
```

### result

```rbs
module TagsHelper
  def scoped_tag: (untyped scope) -> String
  def translated_tag: -> String
  def direct_tag: -> String
end
```

## Keep deleted controller parameters unknown

### update

```ruby
class ParametersController < ActionController::Base
  def deleted_value = params.delete(:value)
end
```

### result

```rbs
class ParametersController < ActionController::Base
  def deleted_value: -> untyped
end
```

## The truncate helper returns nil for a nil text

### update

```ruby
module FormatHelper
  def short(text) = truncate(text, length: 10)
end
```

### result

```rbs
module FormatHelper
  def short: (untyped text) -> String?
end
```

## Resolve text and number helpers in helper modules

### update

```ruby
module FormatHelper
  def ago(time) = time_ago_in_words(time)

  def count = number_with_delimiter(1000)

  def posts_label = pluralize(2, "post")

  def joined = safe_join(["a", "b"])

  def box = content_tag(:div, "x")

  def logo = image_tag("logo.png")

  def body = simple_format("text")

  def clean = sanitize("<b>x</b>")
end
```

### result

```rbs
module FormatHelper
  def ago: (untyped time) -> String
  def count: -> String?
  def posts_label: -> String
  def joined: -> String
  def box: -> String
  def logo: -> String
  def body: -> String
  def clean: -> ActiveSupport::SafeBuffer?
end
```

## Resolve dom_id in helper modules

### update

```ruby
module RowsHelper
  def row_id(record) = dom_id(record)
end
```

### result

```rbs
module RowsHelper
  def row_id: (untyped record) -> String
end
```

## The html escape helper returns a string

### update

```ruby
module ProjectsHelper
  def project_label(project) = h(project.name)

  def escaped(text) = html_escape(text)

  def project_link(project)
    if project.archived?
      h(project.name)
    else
      link_to(project.name, "/projects")
    end
  end
end
```

### result

```rbs
module ProjectsHelper
  def project_label: (untyped project) -> String
  def escaped: (untyped text) -> String
  def project_link: (untyped project) -> String
end
```

## A view helper that renders is not void because a controller includes it

```yaml
rails_version: 7.1.0
```

### update

### file: app/controllers/users_controller.rb

```ruby
class UsersController < ActionController::Base
  include SortingHelper
  include PlainHelper

  def listing = plain("/users")
end
```

```ruby
module ButtonHelper
  def link_button_to(name = nil, href = nil)
    render Thing.new(href: href) do
      name
    end
  end
end

module SortingHelper
  include ButtonHelper

  def sort_direction_button(url)
    link_button_to nil, url
  end
end

module PlainHelper
  def plain(url) = render(Thing.new(url))
end
```

### result

```rbs
module ButtonHelper
  def link_button_to: (?nil name, ?nil href) -> untyped
end

module PlainHelper
  def plain: (String url) -> untyped
end

module SortingHelper
  include ButtonHelper

  def sort_direction_button: (untyped url) -> untyped
end
```

## A controller reads the render of a view helper it includes as void

```yaml
rails_version: 7.1.0
```

### update

### file: app/helpers/plain_helper.rb

```ruby
module PlainHelper
  def plain(url) = render(Thing.new(url))
end
```

```ruby
class UsersController < ActionController::Base
  include PlainHelper

  def listing = plain("/users")
end
```

### result

```rbs
class UsersController < ActionController::Base
  include PlainHelper

  def listing: -> void
end
```

## A controller concern that renders stays void

```yaml
rails_version: 7.1.0
```

### update

### file: app/controllers/users_controller.rb

```ruby
class UsersController < ActionController::Base
  include Denying
end
```

```ruby
module Denying
  def deny = render(plain: "no")

  def deny_twice = deny
end
```

### result

```rbs
module Denying
  def deny: -> void
  def deny_twice: -> void
end
```
