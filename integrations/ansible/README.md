# Ansible collection bembel.core

| Plugin | Type | Use |
|---|---|---|
| `bembel.core.inventory` | Inventory | Reads hosts and `bembel_*` variables from a pinned team query. |
| `bembel.core.facts` | Callback | Sends facts and the run status of each host as observations. |

`scripts/bembel-inventory` gives the same inventory to runners that need an inventory script.

| Rulebook | Use |
|---|---|
| `bembel.core.branch_joined` | ansible-rulebook: runs a playbook on the hosts that a join changed. |
| `bembel.core.branch_joined_job_template` | EDA controller: launches an AAP or AWX job template with `limit` set to those hosts. |

The rulebooks need the collection `ansible.eda` and a Bembel webhook with `signature: body-hmac`. See [Start jobs after a join](https://dennisklein.github.io/bembel/how-to/jobs-after-joins/).

See the [integrations page](https://dennisklein.github.io/bembel/design/integrations/#ansible) for the options.
