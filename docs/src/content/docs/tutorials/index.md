---
title: Tutorials
description: Guided paths from a local Bembel to a first join, a new field and an Ansible run.
sidebar:
  order: 0
---

Each tutorial is a path with numbered steps, commands and their expected output. Do them in this order: each one starts where the one before ends.

| Tutorial | You learn | Time |
|---|---|---|
| [Run Bembel on your laptop](/bembel/tutorials/run-locally/) | Build Bembel, start PostgreSQL and a dev Keycloak, bootstrap the first admin team, log in. | 30 min |
| [Your first change](/bembel/tutorials/first-change/) | Create a Network space, allocate an address on a branch, forecast, approve and join. | 15 min |
| [Add a field](/bembel/tutorials/add-a-field/) | Add a field and a CEL rule on a branch, see the finding, clear it and join. | 15 min |
| [Feed Ansible](/bembel/tutorials/feed-ansible/) | Read hosts with the inventory plugin, send facts back and see drift. | 20 min |

You need a Linux or macOS laptop with Docker or Podman, and [mise](https://mise.jdx.dev/). The tutorials use the CLI. The first three also name the UI pages for the same work.
