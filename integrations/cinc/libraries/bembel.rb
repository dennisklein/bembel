# frozen_string_literal: true

# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)

module Bembel
  # Bembel data that a recipe cannot use.
  class DataError < StandardError; end

  # Recipe helpers for node['bembel'].
  module Helpers
    # The node data of Bembel. Raises Bembel::DataError when the Ohai plugin
    # has no data, or when the data is older than max_age seconds.
    def bembel_data!(max_age: 86_400)
      data = node['bembel']
      meta = data && data['_meta']
      raise DataError, 'no Bembel data: the Ohai plugin bembel did not run' unless meta

      from = meta['from']
      raise DataError, 'no Bembel data: Bembel did not answer and there is no cache' if from == 'none'

      age = Bembel::Helpers.age(meta['fetched_at'])
      if age.nil? || age > max_age
        raise DataError, "the Bembel data from #{from} is #{age ? age.round : 'of unknown'} s old; " \
                         "the limit is #{max_age} s"
      end
      data
    end

    # Seconds since an RFC 3339 time, or nil.
    def self.age(text)
      require 'time'
      Time.now.utc - Time.iso8601(text.to_s)
    rescue ArgumentError
      nil
    end
  end
end

Chef::DSL::Universal.include(Bembel::Helpers) if defined?(Chef::DSL::Universal)
