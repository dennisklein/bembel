# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)

from __future__ import annotations

import json
import os
import subprocess
import sys

from ansible_collections.bembel.core.tests.unit.fake_bembel import FakeBembel, fixture

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "..", "..", "scripts", "bembel-inventory")


def run(url, *args, query="ansible-hosts@7"):
    env = {k: v for k, v in os.environ.items() if not k.startswith("BEMBEL_")}
    env.update({"BEMBEL_URL": url, "BEMBEL_TOKEN": "bmb_svc_test", "BEMBEL_QUERY": query, "no_proxy": "127.0.0.1"})
    return subprocess.run([sys.executable, SCRIPT, *args], env=env, capture_output=True, text=True, timeout=60, check=False)


def test_list_prints_the_answer():
    with FakeBembel() as fake:
        fake.route("GET", "/v1/spaces/cfg/inventory/ansible", fixture("inventory.json"))
        result = run(fake.url, "--list")
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == fixture("inventory.json")
    assert fake.calls[0]["headers"]["Authorization"] == "Bearer bmb_svc_test"
    assert fake.calls[0]["query"] == {"query": "ansible-hosts@7", "context": "main"}


def test_host_prints_the_variables_of_one_host():
    hostvars = fixture("inventory.json")["_meta"]["hostvars"]["cn-017.example.org"]
    with FakeBembel() as fake:
        fake.route("GET", "/v1/spaces/cfg/inventory/ansible/hosts/cn-017.example.org", hostvars)
        result = run(fake.url, "--host", "cn-017.example.org")
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == hostvars


def test_a_problem_fails_with_its_code():
    with FakeBembel() as fake:
        fake.route("GET", "/v1/spaces/cfg/inventory/ansible", {"code": "validation.failed", "detail": "unpinned"}, 422)
        result = run(fake.url, "--list")
    assert result.returncode != 0
    assert "422 validation.failed: unpinned" in result.stderr


def test_an_unpinned_query_fails_before_a_call():
    with FakeBembel() as fake:
        result = run(fake.url, "--list", query="ansible-hosts")
    assert result.returncode != 0
    assert fake.calls == []
