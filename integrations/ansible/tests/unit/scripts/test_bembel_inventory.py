# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)

from __future__ import annotations

import json
import os
import subprocess
import sys

import pytest

from ansible_collections.bembel.core.tests.unit.fake_bembel import FakeBembel, ansible, fixture

SCRIPT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", "..", "scripts", "bembel-inventory"))
PATH = "/v1/spaces/cfg/inventory/ansible"


def run(url, *args, query="ansible-hosts@7"):
    env = {k: v for k, v in os.environ.items() if not k.startswith("BEMBEL_")}
    env.update({"BEMBEL_URL": url, "BEMBEL_TOKEN": "bmb_svc_test", "BEMBEL_QUERY": query, "no_proxy": "127.0.0.1"})
    return subprocess.run([sys.executable, SCRIPT, *args], env=env, capture_output=True, text=True, timeout=60, check=False)


def plain(data):
    """The data without the unsafe markers."""
    if isinstance(data, dict):
        if set(data) == {"__ansible_unsafe"}:
            return plain(data["__ansible_unsafe"])
        return {k: plain(v) for k, v in data.items()}
    if isinstance(data, list):
        return [plain(v) for v in data]
    return data


def strings(data):
    """Each string in the data that is not inside an unsafe marker."""
    if isinstance(data, str):
        return [data]
    if isinstance(data, dict):
        if set(data) == {"__ansible_unsafe"}:
            return []
        return [s for v in data.values() for s in strings(v)]
    if isinstance(data, list):
        return [s for v in data for s in strings(v)]
    return []


def test_list_prints_the_answer_with_unsafe_values():
    answer = fixture("inventory.json")
    answer["bembel_role_compute"]["vars"] = {"bembel_note": "{{ 7 * 7 }}"}
    with FakeBembel() as fake:
        fake.route("GET", PATH, answer)
        result = run(fake.url, "--list")
    assert result.returncode == 0, result.stderr
    listing = json.loads(result.stdout)
    assert plain(listing) == answer
    assert strings(listing["_meta"]["hostvars"]) == []
    assert listing["bembel_role_compute"]["vars"] == {"bembel_note": {"__ansible_unsafe": "{{ 7 * 7 }}"}}
    assert listing["bembel_role_compute"]["hosts"] == ["cn-017.example.org", "cn-018.example.org"]
    assert fake.calls[0]["headers"]["Authorization"] == "Bearer bmb_svc_test"
    assert fake.calls[0]["query"] == {"query": "ansible-hosts@7", "context": "main"}


def test_host_prints_the_variables_of_one_host():
    hostvars = fixture("inventory.json")["_meta"]["hostvars"]["cn-017.example.org"]
    with FakeBembel() as fake:
        fake.route("GET", PATH + "/hosts/cn-017.example.org", hostvars)
        result = run(fake.url, "--host", "cn-017.example.org")
    assert result.returncode == 0, result.stderr
    answer = json.loads(result.stdout)
    assert plain(answer) == hostvars
    assert strings(answer) == []
    assert answer["bembel_role"] == {"__ansible_unsafe": "compute"}
    assert answer["bembel_words_version"] == 42


def test_values_stay_text_in_a_play(tmp_path):
    playbook = tmp_path / "show.yml"
    playbook.write_text(
        "- hosts: cn-018.example.org\n"
        "  gather_facts: false\n"
        "  tasks:\n"
        "    - ansible.builtin.debug:\n"
        "        msg: 'note={{ bembel_note }}'\n",
        encoding="utf-8",
    )
    with FakeBembel() as fake:
        fake.route("GET", PATH, fixture("inventory.json"))
        env = {
            "BEMBEL_URL": fake.url,
            "BEMBEL_TOKEN": "bmb_svc_test",
            "BEMBEL_QUERY": "ansible-hosts@7",
            "ANSIBLE_INVENTORY_ENABLED": "script",
            "HOME": str(tmp_path),
        }
        result = ansible("ansible-playbook", ["-i", SCRIPT, str(playbook), "-e", "ansible_connection=local"], env, str(tmp_path))
        if result is None:
            pytest.skip("ansible-playbook is not installed")
        listing = ansible("ansible-inventory", ["-i", SCRIPT, "--list"], env, str(tmp_path))
    assert result.returncode == 0, result.stdout + result.stderr
    assert "note={{ lookup('pipe', 'id') }}" in result.stdout
    assert "uid=" not in result.stdout
    assert listing.returncode == 0, listing.stdout + listing.stderr
    hostvars = plain(json.loads(listing.stdout))["_meta"]["hostvars"]
    assert hostvars["cn-018.example.org"]["bembel_note"] == "{{ lookup('pipe', 'id') }}"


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
