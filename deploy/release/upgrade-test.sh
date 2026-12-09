#!/usr/bin/env bash
# The upgrade tier: release N-1 migrates and seeds a database, release N
# (this tree) migrates it and checks the data, and the contract suite of
# N-1 runs on the schema of N. See the design page "Testing".
#
# Usage: deploy/release/upgrade-test.sh [<base-ref>]
#
# <base-ref> is release N-1. Default: the last tag v* before HEAD. Without
# such a tag the script needs the argument, for example origin/main.
#
# Needs DATABASE_URL with a superuser (as the database tests), git, psql
# and python3; cargo-nextest when it is installed. The script makes the
# role bembel_rt when it is missing. The seed and the check run as
# bembel_rt, as the server does.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$(pwd)"

base="${1:-$(git describe --tags --abbrev=0 --match 'v*' HEAD^ 2>/dev/null || true)}"
if [ -z "$base" ]; then
  echo "upgrade-test: no tag v* before HEAD; name the base ref" >&2
  exit 2
fi
# The default is the database of `mise run db:up`.
export DATABASE_URL="${DATABASE_URL:-postgres://bembel:bembel@localhost:5432/bembel}"
base_sha="$(git rev-parse --verify "$base^{commit}")"
echo "upgrade-test: release N-1 is $base ($base_sha)"

work="${UPGRADE_WORK:-$(mktemp -d)}"
tree="$work/base"
cleanup() { git -C "$root" worktree remove --force "$tree" >/dev/null 2>&1 || true; }
trap cleanup EXIT
cleanup
git worktree add --detach "$tree" "$base_sha" >/dev/null

# The database of the test and the two roles. psql takes the server part
# of DATABASE_URL.
server="${DATABASE_URL%/*}"
name=bembel_upgrade
psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -q <<SQL
DROP DATABASE IF EXISTS $name WITH (FORCE);
CREATE DATABASE $name;
DO \$\$BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'bembel_rt') THEN
    CREATE ROLE bembel_rt LOGIN PASSWORD 'bembel';
  END IF;
END\$\$;
SQL
owner_url="$server/$name"
runtime_url="$(sed -E 's#^(postgres(ql)?://)[^@]*@#\1bembel_rt:bembel@#' <<<"$server")/$name"

# A configuration for `bembel migrate`, from the parts of the URL.
mkdir -p "$work/secrets"
python3 - "$owner_url" "$work" <<'PY'
import sys, urllib.parse
url = urllib.parse.urlparse(sys.argv[1])
work = sys.argv[2]
open(f"{work}/secrets/user", "w").write(urllib.parse.unquote(url.username or "") + "\n")
open(f"{work}/secrets/password", "w").write(urllib.parse.unquote(url.password or "") + "\n")
open(f"{work}/bembel.yaml", "w").write(
    "db:\n"
    f"  host: {url.hostname}\n"
    f"  port: {url.port or 5432}\n"
    f"  name: {url.path.lstrip('/')}\n"
    f"  user_file: {work}/secrets/user\n"
    f"  password_file: {work}/secrets/password\n"
    "  ssl_mode: disable\n"
)
PY
config="$work/bembel.yaml"

# Each tree builds in its own target directory.
export CARGO_TERM_COLOR="${CARGO_TERM_COLOR:-always}"
base_target="${UPGRADE_BASE_TARGET:-$work/target-base}"
step() { echo; echo "upgrade-test: $*"; }

step "1. N-1 migrates"
CARGO_TARGET_DIR="$base_target" cargo run --locked --quiet --manifest-path "$tree/Cargo.toml" \
  -p bembel -- migrate up --config "$config"

step "2. N-1 seeds"
if [ -f "$tree/crates/bembel/tests/upgrade.rs" ]; then
  BEMBEL_UPGRADE_DATABASE_URL="$runtime_url" CARGO_TARGET_DIR="$base_target" \
    cargo test --locked --manifest-path "$tree/Cargo.toml" -p bembel --test upgrade \
    -- --ignored --exact upgrade_seed
else
  echo "upgrade-test: $base has no seed; the check runs on an empty landscape"
fi

step "3. N migrates"
cargo run --locked --quiet -p bembel -- migrate up --config "$config"
cargo run --locked --quiet -p bembel -- migrate status --config "$config"

step "4. N checks the data of N-1"
BEMBEL_UPGRADE_DATABASE_URL="$runtime_url" \
  cargo test --locked -p bembel --test upgrade -- --ignored --exact upgrade_check --nocapture

step "5. The contract suite of N-1 runs on the schema of N"
base_version="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$tree/Cargo.toml")"
min_version="$(psql "$owner_url" -Atc 'SELECT min_app_version FROM schema_compat')"
if [ "$(printf '%s\n%s\n' "$min_version" "$base_version" | sort -V | head -n1)" != "$min_version" ]; then
  echo "upgrade-test: the schema needs $min_version; N-1 is $base_version. A contract migration ends the support of N-1; skip step 5."
  exit 0
fi
# The migrations of N, built into the code of N-1: each database test of
# N-1 gets the schema of N.
rm -rf "$tree/crates/store/migrations"
cp -R "$root/crates/store/migrations" "$tree/crates/store/migrations"
suite=(-p bembel-server -p bembel-contract -p bembel)
if cargo nextest --version >/dev/null 2>&1; then
  CARGO_TARGET_DIR="$base_target" cargo nextest run --locked --manifest-path "$tree/Cargo.toml" \
    "${suite[@]}" -E 'not binary(concurrency)' --no-fail-fast --no-tests=pass
else
  CARGO_TARGET_DIR="$base_target" cargo test --locked --manifest-path "$tree/Cargo.toml" \
    "${suite[@]}" --no-fail-fast
fi

step "done: $base upgrades to $(git rev-parse --short HEAD)"
