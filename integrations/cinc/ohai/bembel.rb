# frozen_string_literal: true

# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)
#
# The Ohai plugin bembel: the node data of Bembel in node['bembel'].
#
# client.rb:
#   ohai.plugin[:bembel][:url]        = "https://bembel.example.org"
#   ohai.plugin[:bembel][:token_file] = "/etc/bembel/node-token"
#   ohai.plugin[:bembel][:timeout]    = 5
#
# The plugin fetches inventory.chef-node with the record-bound node token.
# On success it writes the answer to the cache file (mode 0600); on a
# failure it reads the cache. node['bembel']['_meta']['from'] is live,
# cache or none. A cache file that it cannot write gives only a warning.
# It rotates the token when less than 30 days remain.
# The file needs nothing but the Ruby standard library and Ohai.

Ohai.plugin(:Bembel) do
  provides 'bembel'
  depends 'fqdn'

  # Methods, not constants: the block of Ohai.plugin has the top level as
  # its lexical scope.
  def defaults
    {
      token_file: '/etc/bembel/node-token',
      timeout: 5,
      secret_refs: false,
      space: 'cfg',
      cache_file: '/var/cache/bembel/node.json',
      token_state_file: '/var/cache/bembel/token.json'
    }
  end

  # Rotate the token when less than this many seconds remain.
  def rotate_before
    30 * 86_400
  end

  def option(name)
    value = configuration(name)
    value.nil? ? defaults[name] : value
  end

  def now
    Time.now.utc
  end

  def bembel_request(method, uri, token)
    request = method == :post ? Net::HTTP::Post.new(uri) : Net::HTTP::Get.new(uri)
    request['Authorization'] = "Bearer #{token}"
    request['Accept'] = 'application/json'
    request['User-Agent'] = 'ohai-bembel/0.1.0'
    request
  end

  # Calls the API. Returns the parsed JSON answer, or raises.
  def bembel_call(method, path, token)
    require 'json'
    require 'net/http'
    require 'uri'

    uri = URI.join(option(:url).to_s.sub(%r{/*\z}, '/'), "v1/#{path}")
    request = bembel_request(method, uri, token)
    timeout = option(:timeout).to_f
    response = Net::HTTP.start(uri.host, uri.port, use_ssl: uri.scheme == 'https',
                                                   open_timeout: timeout, read_timeout: timeout) do |http|
      http.request(request)
    end
    raise "Bembel answered #{response.code} for #{uri.path}" unless response.is_a?(Net::HTTPSuccess)

    JSON.parse(response.body)
  end

  # Writes text to a file with mode 0600: temporary file, fsync, rename.
  def write_private(path, text)
    require 'fileutils'
    require 'securerandom'

    FileUtils.mkdir_p(File.dirname(path), mode: 0o700)
    tmp = "#{path}.#{SecureRandom.hex(6)}.tmp"
    File.open(tmp, File::WRONLY | File::CREAT | File::EXCL, 0o600) do |f|
      f.write(text)
      f.flush
      f.fsync
    end
    File.rename(tmp, path)
  ensure
    File.unlink(tmp) if tmp && File.exist?(tmp)
  end

  def read_token
    File.read(option(:token_file)).strip
  end

  def fetch(token)
    require 'uri'

    name = URI.encode_www_form_component(fqdn.to_s)
    space = URI.encode_www_form_component(option(:space).to_s)
    answer = bembel_call(:get, "spaces/#{space}/inventory/chef/nodes/#{name}", token)
    data = answer.is_a?(Hash) ? answer['bembel'] : nil
    raise 'Bembel sent no member bembel' unless data.is_a?(Hash)

    data
  end

  # Writes the cache. A failure gives a warning: the live data stays.
  def write_cache(data, fetched_at)
    require 'json'

    write_private(option(:cache_file), JSON.generate('fetched_at' => fetched_at, 'data' => data))
  rescue StandardError => e
    logger.warn("Plugin Bembel: cannot write the cache: #{e.message}")
  end

  def read_cache
    require 'json'

    cached = JSON.parse(File.read(option(:cache_file)))
    return nil unless cached.is_a?(Hash) && cached['data'].is_a?(Hash)

    cached
  rescue SystemCallError, JSON::ParserError
    nil
  end

  # The expiry of the current token from the state file, or nil when the
  # state belongs to another token.
  def token_expiry(token)
    require 'digest'
    require 'json'
    require 'time'

    state = JSON.parse(File.read(option(:token_state_file)))
    return nil unless state['token_sha256'] == Digest::SHA256.hexdigest(token)

    Time.iso8601(state['expires_at'])
  rescue SystemCallError, JSON::ParserError, ArgumentError, TypeError
    nil
  end

  # Rotates the token when its expiry is unknown or less than 30 days away.
  # The old token stays valid for 7 days, so a failure here is no outage.
  def rotate_token(token)
    require 'digest'
    require 'json'

    expiry = token_expiry(token)
    return if expiry && expiry - now > rotate_before

    answer = bembel_call(:post, 'tokens/self/rotate', token)
    fresh = answer['token'].to_s
    raise 'Bembel sent no token' if fresh.empty?

    write_private(option(:token_file), "#{fresh}\n")
    write_private(option(:token_state_file), JSON.generate(
                                               'token_sha256' => Digest::SHA256.hexdigest(fresh),
                                               'expires_at' => answer['expires_at']
                                             ))
  rescue StandardError => e
    logger.warn("Plugin Bembel: token rotation failed: #{e.message}")
  end

  collect_data(:default) do
    require 'json'
    require 'time'

    result = nil
    if option(:url).to_s.empty?
      logger.warn('Plugin Bembel: ohai.plugin[:bembel][:url] is not set')
    else
      begin
        token = read_token
        data = fetch(token)
        data.delete('secret_refs') unless option(:secret_refs)
        fetched_at = now.iso8601
        result = data.merge('_meta' => { 'from' => 'live', 'fetched_at' => fetched_at })
        write_cache(data, fetched_at)
        rotate_token(token)
      rescue StandardError => e
        logger.warn("Plugin Bembel: #{e.message}; reading the cache")
      end
    end
    if result.nil?
      cached = read_cache
      result = if cached
                 data = cached['data']
                 data.delete('secret_refs') unless option(:secret_refs)
                 data.merge('_meta' => { 'from' => 'cache', 'fetched_at' => cached['fetched_at'] })
               else
                 { '_meta' => { 'from' => 'none', 'fetched_at' => nil } }
               end
    end
    bembel Mash.new(result)
  end
end
