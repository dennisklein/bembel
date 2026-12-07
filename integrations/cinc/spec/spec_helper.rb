# frozen_string_literal: true

require 'json'
require 'ohai'
require 'tmpdir'
require 'webmock/rspec'

PLUGIN_PATH = File.expand_path('../ohai/bembel.rb', __dir__)
BEMBEL = 'https://bembel.example.org'
NODE_PATH = "#{BEMBEL}/v1/spaces/cfg/inventory/chef/nodes/cn-017.example.org".freeze
ROTATE_PATH = "#{BEMBEL}/v1/tokens/self/rotate".freeze

# The node data of the integrations page.
NODE = {
  'bembel' => {
    'id' => 'dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D',
    'fqdn' => 'cn-017.example.org',
    'state' => 'active', 'role' => 'compute', 'image' => 'rocky-9.5',
    'site' => 'site-a', 'rack' => 'R07',
    'interfaces' => [{ 'name' => 'eno1', 'mac' => '00:00:5e:00:53:22', 'addresses' => ['192.0.2.17'] }],
    'groups' => ['slurm-gpu'],
    'maintenance_window' => { 'rrule' => 'FREQ=WEEKLY;BYDAY=TU', 'start' => '06:00', 'duration' => 'PT2H',
                              'tz' => 'UTC' },
    'secret_refs' => { 'bmc_password' => 'vault:kv/hpc/bmc/cn-017#password' },
    'context' => 'main', 'words_version' => 42
  }
}.freeze

module BembelSpec
  def configure(options)
    Ohai.config[:plugin].delete(:bembel)
    options.each { |key, value| Ohai.config[:plugin][:bembel][key] = value }
  end

  def run_plugin
    ohai = Ohai::System.new
    plugin = Ohai::Loader.new(ohai).load_plugin(PLUGIN_PATH)
    allow(plugin).to receive(:fqdn).and_return('cn-017.example.org')
    plugin.run
    ohai.data['bembel']
  end

  def mode(path)
    File.stat(path).mode & 0o777
  end
end

RSpec.configure do |config|
  config.include BembelSpec
  config.disable_monkey_patching!
  config.around do |example|
    Dir.mktmpdir('bembel-spec') do |dir|
      @dir = dir
      example.run
    end
  end
end
