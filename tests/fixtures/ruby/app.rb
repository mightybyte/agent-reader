# Ruby summarizer fixture

require 'json'
require_relative 'helper'

class Application
  def initialize(name)
    @name = name
  end

  def run
    puts "Running #{@name}"
  end
end

module Utils
  def self.format_time(t)
    t.strftime("%Y-%m-%d")
  end
end

# def fake() end
def real_method
  42
end
