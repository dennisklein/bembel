#!/usr/bin/env bash
# Deletes the kind cluster bembel-dev.
set -euo pipefail
kind delete cluster --name bembel-dev
