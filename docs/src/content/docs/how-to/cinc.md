---
title: Use Bembel with Cinc
description: Read node data in recipes with the Ohai plugin bembel, and send run reports to the built-in data collector.
sidebar:
  order: 9
---

:::tip[What you learn]
A Cinc client reads its Bembel data as `node['bembel']`, and Bembel gets the run status and facts back. The same operations serve Chef Infra.
:::

## Before you start

- Cinc Client 18 or later.
- The cookbook `bembel` from `integrations/cinc` in your cookbook source.
- A node token in `/etc/bembel/node-token`, mode `0600`. See [enrol node tokens](/bembel/how-to/tokens/#enrol-node-tokens).

## 1. Load the Ohai plugin

1. Add the cookbook `bembel` to the run list, or as a dependency in `metadata.rb`:

   ```ruby
   depends 'bembel'
   ```

2. Configure the plugin in `client.rb`:

   ```ruby
   ohai.plugin[:bembel][:url]        = 'https://bembel.example.org'
   ohai.plugin[:bembel][:token_file] = '/etc/bembel/node-token'
   ohai.plugin[:bembel][:timeout]    = 5
   ```

3. Run the client. The plugin runs in the compile phase of the same run.

   ```sh
   cinc-client
   ```

The plugin calls `GET /v1/spaces/cfg/inventory/chef/nodes/<fqdn>`:

- On success it writes `/var/cache/bembel/node.json`. When it cannot write the cache, it logs a warning and uses the live data.
- On a failure it reads that cache.

| Key | Default | Use |
|---|---|---|
| `url` | — | Base URL of Bembel |
| `token_file` | `/etc/bembel/node-token` | The node token. The plugin rotates it when less than 30 days remain, and on the first run, when it does not know the expiry |
| `timeout` | `5` | Seconds |
| `secret_refs` | `false` | Add `secret_refs` to the node data |
| `space` | `cfg` | The space of the host |
| `cache_file` | `/var/cache/bembel/node.json` | The last good answer, mode `0600` |
| `token_state_file` | `/var/cache/bembel/token.json` | The expiry of the token after a rotation |

## 2. Read the data in a recipe

`bembel_data!` raises when the plugin had no data, or when the data is older than `max_age` seconds.

```ruby
data = bembel_data!(max_age: 86_400)
template '/etc/motd' do
  source 'motd.erb'
  variables(role: data['role'], rack: data['rack'], window: data['maintenance_window'])
end
```

`node['bembel']['_meta']['from']` is `live`, `cache` or `none`.

:::caution
With `secret_refs = true`, also set `blocked_automatic_attributes ['bembel/secret_refs']` in `client.rb`. Then the server never stores the references with the node.
:::

## 3. Send run reports

The URL of the data collector is `https://bembel.example.org/v1/integrations/chef/data-collector`. Only `run_converge` messages make observations. Bembel keeps at most one report per node per minute.

### Local or solo mode

The client sends with its node token:

```ruby
# client.rb
data_collector.server_url 'https://bembel.example.org/v1/integrations/chef/data-collector'
data_collector.token File.read('/etc/bembel/node-token').strip if File.exist?('/etc/bembel/node-token')
```

Bembel takes a message only when `node_name` is the host of the token.

### Server mode

The Cinc Server forwards the messages. It uses a service token with the scope `observe` in `cfg`, of a service with the source `chef` and the role `observer` in `cfg`.

```ruby
# cinc-server.rb
data_collector['root_url'] = 'https://bembel.example.org/v1/integrations/chef/data-collector'
```

```sh
cinc-server-ctl set-secret data_collector token 'bmb_svc_…'
cinc-server-ctl reconfigure
```

## 4. Check the result

```sh
bembel observations list --space cfg --thing 01JF3Z7T5K8M2Q9W4X6Y1B0C3D --source chef
bembel drift list --space cfg --kind config/host
```

The observed fields are `config/run.status`, `config/host.policy-name`, `config/host.os-image` and the fact map of the [run reports](/bembel/design/integrations/#run-reports).

## 5. Write data bag items (optional)

Use data bag items when recipes on other nodes read the data of many hosts, for example a monitoring server. The node data of step 1 stays the source for each node itself.

1. On the Cinc Server, make a client `bembel` and give it write access to the data bag only.
2. Put its key in a secret and name it as a credential with the host of the Cinc Server in `allowed_hosts`.
3. Declare the target:

```json
{
  "kind": "chef-data-bag",
  "query": "cinc-hosts@3",
  "root": "bembel_hosts/",
  "path": "{host.hostname}.json",
  "credential": "cinc-bembel",
  "push": {"to": "chef", "url": "https://cinc.example.org/organizations/hpc", "client": "bembel"}
}
```

```sh
bembel exports put --space cfg --target node-facts --file node-facts.json
```

After each join, the items change. A recipe reads one:

```ruby
item = data_bag_item('bembel_hosts', 'cn-017')
item['bembel']['values']['config/host.role']   # => "compute"
```

- The query takes plain fields only. A `sensitive` or `secret-ref` field fails the build.
- `bembel exports list --space cfg` shows `push.state` and `push.error` of the target.

:::tip[Next]
- [Chef and Cinc in the design](/bembel/design/integrations/#chef-and-cinc)
- [Inventory operations](/bembel/reference/api/#observed-facts-and-inventory)
:::
