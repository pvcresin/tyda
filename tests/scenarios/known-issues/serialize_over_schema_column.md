# Known issues / serialize over a schema column

## A typed serialized attribute keeps its type next to a Struct with methods

### update

`db/schema.rb`

```ruby
ActiveRecord::Schema[7.1].define(version: 2024_01_01) do
  create_table "webhooks", force: :cascade do |t|
    t.string "url", null: false
    t.text "events"
  end
end
```

```ruby
class ApplicationRecord < ActiveRecord::Base; end

class Webhook < ApplicationRecord
  Executor = Struct.new(:url, :payload, :secret) do
    def call
      if secret.present?
      end
      Rails.logger.debug { "Webhook: POST #{url}" }
      valid_ips.each do |ip|
        begin
          http = ::Net::HTTP.start(
          )
          begin
          end
        end
        begin
        end
      end
    end

    def valid_ips
    end

    def compute_signature
    end
  end

  serialize :events, coder: YAML, type: Array

  def a = events
end
```

### result

```rbs
class ApplicationRecord < ActiveRecord::Base
end

class Webhook < ApplicationRecord
  def events: -> Array[untyped]
  def events=: (Array[untyped] events) -> Array[untyped]
  def a: -> Array[untyped]
end

class Webhook::Executor < Struct[untyped]
  def url: -> untyped
  def url=: (untyped url) -> untyped
  def payload: -> untyped
  def payload=: (untyped payload) -> untyped
  def secret: -> untyped
  def secret=: (untyped secret) -> untyped
  def initialize: (untyped url, untyped payload, untyped secret) -> void
  def self.members: -> Array[:payload | :secret | :url]
  def call: -> untyped
  def valid_ips: -> nil
  def compute_signature: -> nil
end
```
