#!/usr/bin/env bash
# Local mode: a PostgreSQL 16 container on localhost:5432 with the
# migrations applied. Run the server with:
#   cargo run -p bembel -- server --config deploy/dev/bembel.local.yaml
set -euo pipefail
cd "$(dirname "$0")/../.."

engine="$(command -v docker || command -v podman || true)"
if [ -z "$engine" ]; then
  echo "db-up: docker or podman is required" >&2
  exit 1
fi
name=bembel-dev-db

if "$engine" container inspect "$name" >/dev/null 2>&1; then
  "$engine" start "$name" >/dev/null
else
  "$engine" run --detach --name "$name" \
    --env POSTGRES_USER=bembel --env POSTGRES_PASSWORD=bembel --env POSTGRES_DB=bembel \
    --publish 127.0.0.1:5432:5432 postgres:16 >/dev/null
fi
until "$engine" exec "$name" pg_isready --username bembel --dbname bembel >/dev/null 2>&1; do
  sleep 1
done

# The credential files that bembel.local.yaml names. Git ignores .dev/.
mkdir -p .dev/db
printf 'bembel\n' > .dev/db/username
printf 'bembel\n' > .dev/db/password

cargo run --quiet -p bembel -- migrate up --config deploy/dev/bembel.local.yaml
echo "db-up: PostgreSQL listens on localhost:5432 (database bembel, user bembel)"
