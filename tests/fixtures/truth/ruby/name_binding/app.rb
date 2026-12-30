class Store
  def save
    1
  end

  alias keep save
  alias_method :hold, :save
end

def helper
  2
end

def uses_alias
  store = Store.new
  store.keep
end

def uses_alias_method
  store = Store.new
  store.hold
end

def block_name(values)
  values.each { |helper| helper.call }
end

def after_block(values)
  values.each { |helper| }
  helper()
end

def rescued
  yield
rescue Failure => failure
  failure.explain
end

class Failure < StandardError
  def explain
    3
  end
end
