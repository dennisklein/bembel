# frozen_string_literal: true

require 'time'
require_relative '../libraries/bembel'

RSpec.describe Bembel::Helpers do
  subject(:recipe) do
    helpers = described_class
    data = node_data
    Class.new do
      include helpers

      define_method(:node) { { 'bembel' => data } }
    end.new
  end

  def meta(from, age)
    { 'role' => 'compute', '_meta' => { 'from' => from, 'fetched_at' => (Time.now.utc - age).iso8601 } }
  end

  context 'with live data' do
    let(:node_data) { meta('live', 10) }

    it 'returns the data' do
      expect(recipe.bembel_data!['role']).to eq('compute')
    end
  end

  context 'with a young cache' do
    let(:node_data) { meta('cache', 3600) }

    it 'returns the data' do
      expect(recipe.bembel_data!['_meta']['from']).to eq('cache')
    end

    it 'raises with a shorter limit' do
      expect { recipe.bembel_data!(max_age: 600) }.to raise_error(Bembel::DataError, /limit is 600 s/)
    end
  end

  context 'with an old cache' do
    let(:node_data) { meta('cache', 2 * 86_400) }

    it 'raises' do
      expect { recipe.bembel_data! }.to raise_error(Bembel::DataError, /from cache/)
    end
  end

  context 'with no data from Bembel' do
    let(:node_data) { { '_meta' => { 'from' => 'none', 'fetched_at' => nil } } }

    it 'raises' do
      expect { recipe.bembel_data! }.to raise_error(Bembel::DataError, /no cache/)
    end
  end

  context 'without the plugin' do
    let(:node_data) { nil }

    it 'raises' do
      expect { recipe.bembel_data! }.to raise_error(Bembel::DataError, /did not run/)
    end
  end
end
