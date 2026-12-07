# frozen_string_literal: true

# client.rb keys for the cookbook bembel. Add the cookbook to the run list
# or as a dependency, so the client loads the Ohai plugin.

ohai.plugin[:bembel][:url]        = 'https://bembel.example.org'
ohai.plugin[:bembel][:token_file] = '/etc/bembel/node-token'
ohai.plugin[:bembel][:timeout]    = 5

# Only when the node needs secret references. The server then never
# stores them with the node.
# ohai.plugin[:bembel][:secret_refs] = true
# blocked_automatic_attributes ['bembel/secret_refs']

# Local or solo mode: the client sends its run reports to Bembel with the
# node token. In server mode the Cinc Server forwards them.
data_collector.server_url 'https://bembel.example.org/v1/integrations/chef/data-collector'
data_collector.token File.read('/etc/bembel/node-token').strip if File.exist?('/etc/bembel/node-token')
