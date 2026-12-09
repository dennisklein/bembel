---
title: Start jobs after a join
description: Send branch.joined events to Event-Driven Ansible, an AAP or AWX job template, or Semaphore, and run the job only on the hosts that the join changed.
sidebar:
  order: 8
---

:::tip[What you learn]
A webhook sends each join of `cfg` to your job runner. The runner starts your playbook with `limit` set to the changed hosts. Bembel never runs the job itself.
:::

```text
join in cfg ──► branch.joined ──► webhook (signed) ──► runner ──► playbook --limit <fqdns>
                                                                     │
                       facts and run status ◄── bembel.core.facts ◄──┘
```

## Before you start

- The plain ansible-core setup of [Use Bembel with Ansible](/bembel/how-to/ansible/) works: the inventory and the fact callback.
- The server has a webhook key: `webhooks.secret_key_file`, or the Helm value `webhooks.secretKey`.
- You have `space.admin` in `cfg` and a CLI session (`bembel login`).
- Bembel reaches the receiver over HTTPS. A receiver in a private range needs its range in `outbound.allow_private`.

## 1. Create the webhook

```sh
bembel webhooks create \
  --url-id https://eda.example.org/bembel \
  --spaces cfg \
  --types branch.joined \
  --signature body-hmac
```

- The answer shows `secret` only once. Put it in the secret store of the runner.
- `body-hmac` adds `X-Bembel-Signature` and `X-Bembel-Hmac-Sha256`. Event-Driven Ansible and Semaphore check these headers.
- The event holds `data.fqdns`: the `fqdn` keys of the changed things, at most 500. With more, `data.fqdns_truncated` is `true` and the list is cut.

The event that the receiver gets:

```json
{
  "specversion": "1.0", "id": "dc1/cfg/48230", "type": "bembel.branch.joined",
  "bembelspace": "cfg", "bembelseq": 48230,
  "data": {"first_seq": 48221, "last_seq": 48230, "fqdns": ["cn-017.example.org", "cn-018.example.org"], "fqdns_truncated": false}
}
```

## 2. Choose the runner

| Runner | Recipe | The job gets |
|---|---|---|
| ansible-rulebook with ansible-core | [Rulebook](#ansible-rulebook) | Extra vars `bembel_event_*`; the playbook sets `hosts` |
| AAP or AWX job template, through the EDA controller | [Job template](#aap-or-awx-job-template) | `limit` and extra vars `bembel_event_*` |
| Semaphore | [Integration](#semaphore) | The environment variable `BEMBEL_EVENT` |

### ansible-rulebook

The collection has the rulebook `bembel.core.branch_joined`. It needs ansible-rulebook and the collection `ansible.eda`.

```sh
export BEMBEL_WEBHOOK_SECRET=whsec_…        # from step 1
export BEMBEL_PLAYBOOK=playbooks/site.yml
export BEMBEL_TLS_CERT=/etc/eda/tls.crt BEMBEL_TLS_KEY=/etc/eda/tls.key
ansible-rulebook -r bembel.core.branch_joined -i inventory/bembel.yml \
  --env-vars BEMBEL_WEBHOOK_SECRET,BEMBEL_PLAYBOOK,BEMBEL_TLS_CERT,BEMBEL_TLS_KEY
```

The playbook runs on the changed hosts, or on all hosts when the list is cut:

```yaml
# playbooks/site.yml
- hosts: "{{ bembel_event_fqdns | default('bembel_all') }}"
  tasks:
    - name: Show the event
      ansible.builtin.debug:
        msg: "Join {{ bembel_event_id }} in {{ bembel_event_space }}"
```

### AAP or AWX job template

AWX and AAP take events through the EDA controller. The collection has the rulebook `bembel.core.branch_joined_job_template`.

1. In the job template, turn on "Prompt on launch" for **Limit** and **Variables**.
2. In the EDA controller, add the collection repository as a project and make a rulebook activation with `branch_joined_job_template.yml`.
3. Give the activation the controller credential and these variables:

```yaml
BEMBEL_WEBHOOK_SECRET: whsec_…
BEMBEL_JOB_TEMPLATE: Configure hosts
BEMBEL_ORGANIZATION: Default
```

4. Point the webhook at the route of the activation, for example `https://eda.example.org/bembel`. The EDA controller ends TLS.

The job gets `limit: cn-017.example.org,cn-018.example.org` and the extra vars `bembel_event_id`, `bembel_event_space` and `bembel_event_seq`.

### Semaphore

Semaphore checks the bare hex digest in a header that you name.

| Field of the integration | Value |
|---|---|
| Template | Your task template |
| Authentication | HMAC, header `X-Bembel-Hmac-Sha256`, secret: the webhook secret |
| Matcher | Body, JSON, key `type`, equals `bembel.branch.joined` |
| Extract value | Body, string, variable `BEMBEL_EVENT`, type environment |

Then use the alias URL of the integration as the webhook URL. The playbook reads the event:

```yaml
- hosts: "{{ (lookup('env', 'BEMBEL_EVENT') | from_json).data.fqdns | default('bembel_all') }}"
  vars:
    bembel_event: "{{ lookup('env', 'BEMBEL_EVENT') | from_json }}"
  tasks:
    - name: Show the event
      ansible.builtin.debug:
        msg: "Join {{ bembel_event.id }}"
```

## 3. Check the deliveries

```sh
bembel webhooks list --space cfg
bembel webhooks deliveries --hook hook_01J… --output table
```

| You see | Do this |
|---|---|
| Attempts with status `401` or `400` | The secret or the header of the runner is wrong. Fix it, then `bembel webhooks update --hook hook_01J… --enabled true` if the webhook is disabled. |
| An error `denied` | The deny list stops the call. Add the range of the receiver to `outbound.allow_private`. |
| `enabled: false` and a `webhook.disabled` event | 9 attempts failed. Fix the receiver, then enable the webhook: it resumes at the failed event. |
| The same `webhook-id` twice | A duplicate. The runner can drop it; the job runs on the same hosts again. |

To send one event again, use `bembel webhooks redeliver --hook hook_01J… --delivery dlv_01J…`.
