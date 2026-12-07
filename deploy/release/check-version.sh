#!/usr/bin/env bash
# Checks that each file that holds the release version holds the same one:
# the Cargo workspace, the chart (version and appVersion), the Ansible
# collection and the Cinc cookbook.
#
# Usage: deploy/release/check-version.sh [<version>]
# Without an argument the version of the Cargo workspace is the reference.
# A leading "v" is removed, so the tag name works too. The cookbook holds
# only major.minor.patch, because Chef versions have no pre-release part.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)"
want="${1:-$cargo}"
want="${want#v}"

if ! [[ "$want" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "check-version: '$want' is not a version major.minor.patch[-pre]" >&2
  exit 1
fi

failed=0
check() {
  local what="$1" got="$2" expected="$3"
  if [ "$got" != "$expected" ]; then
    echo "check-version: $what is '$got', expected '$expected'" >&2
    failed=1
  fi
}

chart=deploy/helm/bembel/Chart.yaml
check "Cargo.toml [workspace.package] version" "$cargo" "$want"
check "$chart version" "$(sed -n 's/^version: *"\{0,1\}\([^"]*\)"\{0,1\} *$/\1/p' "$chart")" "$want"
check "$chart appVersion" "$(sed -n 's/^appVersion: *"\{0,1\}\([^"]*\)"\{0,1\} *$/\1/p' "$chart")" "$want"
check "integrations/ansible/galaxy.yml version" \
  "$(sed -n 's/^version: *\(.*\)$/\1/p' integrations/ansible/galaxy.yml)" "$want"
check "integrations/cinc/metadata.rb version" \
  "$(sed -n "s/^version '\(.*\)'$/\1/p" integrations/cinc/metadata.rb)" "${want%%-*}"

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "check-version: all files hold $want"
