---
title: Branches, review and join
description: Every change to words and data goes on a branch. The space owner reviews a forecast and joins the branch into main.
sidebar:
  order: 3
---

Every change to words and data is a **command** on a **branch**. The change is in use on that branch at once. A **join** brings the branch into **main** after the space owner reviews it.

![The join pipeline: forecast with words, data, rules and gates, then review, then one transaction on main](../../../assets/design/join.svg)

## Branches

A branch belongs to one space. It shows its own changes over the current main. It follows main for all records that it did not change.

| State | Meaning |
|---|---|
| `open` | You send commands. |
| `review` | You asked for a review. A new command sets the branch back to `open`. |
| `approved` | An approver accepted the forecast. |
| `joined` | The changes are in main. |
| `closed` | Nobody joins it. Its events stay. |

## Forecast

A **forecast** is a dry run of the join. It changes nothing.

1. **Words**: combine the word changes with main.
2. **Data**: combine each changed record field by field, with three versions.
3. **Rules**: run the rules on the combined result. List new and cleared findings.
4. **Gates**: check the gates of the space, for example a profile gate.

The data step compares `base` (main when the branch first changed the field), `ours` (the branch) and `theirs` (main at the forecast).

| Case | Result |
|---|---|
| Only one side changed the field | Take that side. |
| Both sides set the same value | Take it. |
| Both sides changed a `set` field | Combine the added and removed values. |
| Both sides set other values | Conflict `field.both-changed`. |

You clear a conflict on the branch with `conflict.resolve`: take `ours`, `theirs` or a new value.

## Review and join

| Join policy | Who approves |
|---|---|
| `owner` (default) | A person with `join.approve` in the space. The author may approve their own branch. |
| `four-eyes` | A person with `join.approve` who did not change the branch. |

- A new finding at level `stop` blocks the join. The approver accepts each new `warning`: `branches.approve` lists them in `accept`.
- Under the policy `owner`, a `branches.join` without an approval approves and joins in one call. It accepts all new warnings of the forecast.
- An approval binds to the hash of the forecast. When main changes the result, the join fails with `409 join.stale`. Run the forecast again and review again.
- Agents and services never approve and never join.

## Contexts

A read names a **context**: `main`, `branch:<id>` or `changeset:<id>`. Add `as_of` to read main at a past time. Tools use contexts too, for example an Ansible check run against a branch.

## Example

An editor moves the device `gpu-017` to the rack `R08`.

1. Open a branch `move-gpu-017` in `phy` (`branches.create`).
2. Send one command to the branch (`commands.submit`):

   ```json
   {"commands": [
     {"op": "record.update", "thing": "dc1/phy:device/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
      "set": {"physical/device.rack": "dc1/phy:rack/01JF3Y8M2C4V6B8N0P2R4T6W8Y",
              "physical/device.position": {"from": 12, "to": 15, "face": "front"}}}
   ]}
   ```

3. Run `branches.forecast`. It shows one changed record, no conflict and one warning of the rule `facility/mixed-airflow@1`. A finding names the rule with its release.
4. Ask for a review (`branches.request-review`).
5. The owner of `phy` accepts the warning and joins (`branches.join` with the forecast hash). Under the policy `owner` this approves and joins in one call.

If a colleague changes `position` on main before the join, the forecast lists `field.both-changed` for `physical/device.position`. The editor resolves it and runs the forecast again:

```json
{"commands": [
  {"op": "conflict.resolve", "thing": "dc1/phy:device/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
   "path": "physical/device.position", "take": "ours"}
]}
```

## Go deeper

- [Branch and join](/bembel/design/branch-and-join/): commands, branch states, the join steps and the join transaction.
- [API reference](/bembel/reference/api/#branches-and-joins): the branch operations.
- Next concept: [Rules and profiles](/bembel/concepts/rules-and-profiles/).
