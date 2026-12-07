#!/usr/bin/env bash
# Removes the PostgreSQL container of local mode with its data.
set -euo pipefail

engine="$(command -v docker || command -v podman || true)"
if [ -z "$engine" ]; then
  echo "db-down: docker or podman is required" >&2
  exit 1
fi
"$engine" rm --force --volumes bembel-dev-db >/dev/null 2>&1 || true
echo "db-down: the container bembel-dev-db is gone"
