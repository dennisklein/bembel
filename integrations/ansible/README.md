# Ansible collection bembel.core

| Plugin | Type | Use |
|---|---|---|
| `bembel.core.inventory` | Inventory | Reads hosts and `bembel_*` variables from a pinned team query. |
| `bembel.core.facts` | Callback | Sends facts and the run status of each host as observations. |

`scripts/bembel-inventory` gives the same inventory to runners that need an inventory script.

See the [integrations page](https://dennisklein.github.io/bembel/design/integrations/#ansible) for the options.
