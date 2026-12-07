#!/usr/bin/env bash
# Runs the tests of the collection bembel.core in a copy under
# ansible_collections/bembel/core:
#   tests/run.sh            pytest of tests/unit; extra arguments go to pytest
#   tests/run.sh sanity     ansible-test sanity; extra arguments go to it
set -euo pipefail
src="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/ansible_collections/bembel"
cp -a "$src" "$work/ansible_collections/bembel/core"
rm -rf "$work/ansible_collections/bembel/core/tests/output"
cd "$work/ansible_collections/bembel/core"
git init --quiet . && git add --all . # ansible-test sanity reads the file list from git

if [ "${1:-}" = sanity ]; then
  shift
  ansible-test sanity --local --python "$(python3 -c 'import sys; print("%d.%d" % sys.version_info[:2])')" "$@"
  exit 0
fi
PYTHONPATH="$work${PYTHONPATH:+:$PYTHONPATH}" python3 -m pytest -p no:cacheprovider tests/unit "$@"
