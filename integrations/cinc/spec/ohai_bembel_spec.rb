# frozen_string_literal: true

require 'digest'
require 'time'

RSpec.describe 'Ohai plugin bembel' do
  let(:token_file) { File.join(@dir, 'node-token') }
  let(:cache_file) { File.join(@dir, 'cache', 'node.json') }
  let(:state_file) { File.join(@dir, 'cache', 'token.json') }
  let(:token) { 'bmb_svc_old' }
  let(:options) do
    { url: BEMBEL, token_file: token_file, cache_file: cache_file, token_state_file: state_file, timeout: 2 }
  end

  def token_state(token, expires_at)
    FileUtils.mkdir_p(File.dirname(state_file))
    File.write(state_file, JSON.generate('token_sha256' => Digest::SHA256.hexdigest(token),
                                         'expires_at' => expires_at.utc.iso8601))
  end

  before do
    File.write(token_file, "#{token}\n")
    token_state(token, Time.now + (90 * 86_400))
    configure(options)
  end

  context 'when Bembel answers' do
    before do
      stub_request(:get, NODE_PATH)
        .with(headers: { 'Authorization' => "Bearer #{token}" })
        .to_return(status: 200, body: JSON.generate(NODE), headers: { 'Content-Type' => 'application/json' })
    end

    it 'puts the node data into node[bembel] with from live' do
      data = run_plugin
      expect(data['role']).to eq('compute')
      expect(data['interfaces'].first['mac']).to eq('00:00:5e:00:53:22')
      expect(data['_meta']['from']).to eq('live')
      expect(Time.iso8601(data['_meta']['fetched_at'])).to be_within(60).of(Time.now)
    end

    it 'leaves out the secret references by default' do
      expect(run_plugin).not_to have_key('secret_refs')
      expect(JSON.parse(File.read(cache_file))['data']).not_to have_key('secret_refs')
    end

    it 'keeps the secret references when the config asks for them' do
      configure(options.merge(secret_refs: true))
      expect(run_plugin['secret_refs']['bmc_password']).to eq('vault:kv/hpc/bmc/cn-017#password')
    end

    it 'writes the cache with mode 0600' do
      run_plugin
      expect(mode(cache_file)).to eq(0o600)
      expect(JSON.parse(File.read(cache_file))['data']['fqdn']).to eq('cn-017.example.org')
    end

    it 'keeps a token with more than 30 days left' do
      run_plugin
      expect(a_request(:post, ROTATE_PATH)).not_to have_been_made
      expect(File.read(token_file).strip).to eq(token)
    end
  end

  context 'when Bembel does not answer' do
    before { stub_request(:get, NODE_PATH).to_timeout }

    it 'reads the cache with from cache' do
      FileUtils.mkdir_p(File.dirname(cache_file))
      File.write(cache_file, JSON.generate('fetched_at' => '2026-01-31T12:00:00Z', 'data' => NODE['bembel']))
      data = run_plugin
      expect(data['role']).to eq('compute')
      expect(data).not_to have_key('secret_refs')
      expect(data['_meta']).to eq('from' => 'cache', 'fetched_at' => '2026-01-31T12:00:00Z')
    end

    it 'gives from none without a cache' do
      expect(run_plugin['_meta']).to eq('from' => 'none', 'fetched_at' => nil)
    end
  end

  it 'reads the cache when Bembel refuses the token' do
    stub_request(:get, NODE_PATH).to_return(status: 403, body: '{"code":"permission.denied"}')
    expect(run_plugin['_meta']['from']).to eq('none')
  end

  it 'gives from none without a url' do
    configure(options.merge(url: nil))
    expect(run_plugin['_meta']['from']).to eq('none')
  end

  context 'when the token ends soon' do
    let(:expires_at) { '2027-03-01T00:00:00Z' }

    before do
      stub_request(:get, NODE_PATH).to_return(status: 200, body: JSON.generate(NODE))
    end

    it 'rotates a token with less than 30 days left' do
      token_state(token, Time.now + (10 * 86_400))
      stub_request(:post, ROTATE_PATH)
        .with(headers: { 'Authorization' => "Bearer #{token}" })
        .to_return(status: 200, body: JSON.generate('token' => 'bmb_svc_new', 'expires_at' => expires_at))
      run_plugin
      expect(File.read(token_file)).to eq("bmb_svc_new\n")
      expect(mode(token_file)).to eq(0o600)
      state = JSON.parse(File.read(state_file))
      expect(state['token_sha256']).to eq(Digest::SHA256.hexdigest('bmb_svc_new'))
      expect(state['expires_at']).to eq(expires_at)
      expect(mode(state_file)).to eq(0o600)
    end

    it 'rotates a token with an unknown end' do
      File.unlink(state_file)
      stub_request(:post, ROTATE_PATH)
        .to_return(status: 200, body: JSON.generate('token' => 'bmb_svc_new', 'expires_at' => expires_at))
      run_plugin
      expect(File.read(token_file).strip).to eq('bmb_svc_new')
    end

    it 'keeps the live data and rotates the token when the cache cannot be written' do
      token_state(token, Time.now + (10 * 86_400))
      stub_request(:post, ROTATE_PATH)
        .to_return(status: 200, body: JSON.generate('token' => 'bmb_svc_new', 'expires_at' => expires_at))
      FileUtils.mkdir_p(File.dirname(cache_file))
      File.write(cache_file, JSON.generate('fetched_at' => '2026-01-31T12:00:00Z', 'data' => NODE['bembel']))
      allow(File).to receive(:open).and_call_original
      allow(File).to receive(:open).with(start_with("#{cache_file}."), any_args)
                                   .and_raise(Errno::ENOSPC)
      data = run_plugin
      expect(data['_meta']['from']).to eq('live')
      expect(Time.iso8601(data['_meta']['fetched_at'])).to be_within(60).of(Time.now)
      expect(JSON.parse(File.read(cache_file))['fetched_at']).to eq('2026-01-31T12:00:00Z')
      expect(File.read(token_file).strip).to eq('bmb_svc_new')
    end

    it 'keeps the old token when the rotation fails' do
      token_state(token, Time.now + 86_400)
      stub_request(:post, ROTATE_PATH).to_return(status: 503)
      data = run_plugin
      expect(data['_meta']['from']).to eq('live')
      expect(File.read(token_file).strip).to eq(token)
    end
  end
end
