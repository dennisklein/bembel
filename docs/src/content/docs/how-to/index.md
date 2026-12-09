---
title: How-to guides
description: Task guides for running Bembel and for connecting tools to it.
sidebar:
  order: 0
---

Each guide solves one task with copy-paste steps. For all options, see the [reference](/bembel/reference/).

## Run Bembel

| Task | Guide |
|---|---|
| Install the Helm chart with a CloudNativePG database, OIDC, an ingress and backups | [Install on Kubernetes](/bembel/how-to/install-kubernetes/) |
| Start a kind cluster with Bembel and Keycloak, or a local database | [Start the development setup](/bembel/how-to/dev-setup/) |
| Check backups and restore to a point in time | [Back up and restore](/bembel/how-to/backup-restore/) |
| Publish a version: image, chart, binaries and integration packages | [Make a release](/bembel/how-to/release/) |

## Control access

| Task | Guide |
|---|---|
| Log persons in with Keycloak or another OIDC provider, and map groups to teams | [Connect an OIDC provider](/bembel/how-to/connect-oidc/) |
| Make service, personal and agent tokens, and enrol node tokens | [Create tokens](/bembel/how-to/tokens/) |
| Let an AI agent read and propose changes through MCP | [Use Bembel from an MCP client](/bembel/how-to/mcp-client/) |

## Connect configuration tools

| Task | Guide |
|---|---|
| Read the Ansible inventory from Bembel and send facts back, also in AWX or AAP | [Use Bembel with Ansible](/bembel/how-to/ansible/) |
| Start a playbook, a job template or a Semaphore task on the hosts that a join changed | [Start jobs after a join](/bembel/how-to/jobs-after-joins/) |
| Read node data in Cinc recipes and send run reports | [Use Bembel with Cinc](/bembel/how-to/cinc/) |
| Write facts into a git state repository through a merge request | [Export files to a git repository](/bembel/how-to/git-export/) |

## Serve and move network data

| Task | Guide |
|---|---|
| Serve BIND zones and Kea subnets from signed bundles, and roll back | [Serve DNS and DHCP with the puller](/bembel/how-to/dns-dhcp/) |
| Move data from OpenNetAdmin or DCIM CSV files into Bembel | [Import from OpenNetAdmin and DCIM CSV](/bembel/how-to/import/) |
