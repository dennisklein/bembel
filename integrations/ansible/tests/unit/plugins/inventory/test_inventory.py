# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)

from __future__ import annotations

import json
import os
import stat
import time

import pytest

from ansible_collections.bembel.core.plugins.plugin_utils.api import duration_seconds
from ansible_collections.bembel.core.tests.unit.fake_bembel import FakeBembel, ansible, fixture

PATH = "/v1/spaces/cfg/inventory/ansible"


def write_config(tmp_path, url, **options):
    config = {"plugin": "bembel.core.inventory", "url": url, "query": "ansible-hosts@7"}
    config.update(options)
    path = tmp_path / "bembel.yml"
    path.write_text(json.dumps(config), encoding="utf-8")
    return path


def inventory_list(tmp_path, config, env=None):
    result = ansible(
        "ansible-inventory",
        ["-i", str(config), "--list"],
        dict({"ANSIBLE_INVENTORY_ENABLED": "bembel.core.inventory", "HOME": str(tmp_path)}, **(env or {})),
        str(tmp_path),
    )
    if result is None:
        pytest.skip("ansible-inventory is not installed")
    return result


def plain(data):
    """The listing without the unsafe markers and the profile of ansible-core 2.19 and later."""
    if isinstance(data, dict):
        if set(data) == {"__ansible_unsafe"}:
            return plain(data["__ansible_unsafe"])
        return {k: plain(v) for k, v in data.items() if k != "profile"}
    if isinstance(data, list):
        return [plain(v) for v in data]
    return data


def said(result):
    """The output of a tool on one line: older releases wrap warnings."""
    return " ".join((result.stdout + result.stderr).split())


def hostvars(listing):
    return plain(listing)["_meta"]["hostvars"]


def test_list_equals_the_golden_file(tmp_path):
    with FakeBembel() as fake:
        fake.route("GET", PATH, fixture("inventory.json"))
        config = write_config(tmp_path, fake.url, compose={"ansible_host": "bembel_primary_address"})
        result = inventory_list(tmp_path, config, {"BEMBEL_TOKEN": "bmb_svc_test"})
    assert result.returncode == 0, result.stderr
    assert plain(json.loads(result.stdout)) == fixture("inventory-list.json")

    call = fake.calls[0]
    assert call["query"] == {"query": "ansible-hosts@7", "context": "main"}
    assert call["headers"]["Authorization"] == "Bearer bmb_svc_test"


def test_options_come_from_the_environment(tmp_path):
    with FakeBembel() as fake:
        fake.route("GET", "/v1/spaces/lab/inventory/ansible", fixture("inventory.json"))
        config = tmp_path / "bembel.yml"
        config.write_text("plugin: bembel.core.inventory\n", encoding="utf-8")
        env = {
            "BEMBEL_URL": fake.url,
            "BEMBEL_SPACE": "lab",
            "BEMBEL_QUERY": "lab-hosts@2",
            "BEMBEL_CONTEXT": "changeset:cs_01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
            "BEMBEL_AS_OF": "2026-01-31T12:00:00Z",
        }
        result = inventory_list(tmp_path, config, env)
    assert result.returncode == 0, result.stderr
    assert fake.calls[0]["query"] == {
        "query": "lab-hosts@2",
        "context": "changeset:cs_01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
        "as_of": "2026-01-31T12:00:00Z",
    }


def test_values_print_as_text(tmp_path):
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
        config = write_config(tmp_path, fake.url, compose={"bembel_copy": "bembel_note"})
        result = ansible(
            "ansible-playbook",
            ["-i", str(config), str(playbook), "-e", "ansible_connection=local"],
            {"ANSIBLE_INVENTORY_ENABLED": "bembel.core.inventory", "HOME": str(tmp_path)},
            str(tmp_path),
        )
        if result is None:
            pytest.skip("ansible-playbook is not installed")
        listing = inventory_list(tmp_path, config)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "note={{ lookup('pipe', 'id') }}" in result.stdout
    assert "uid=" not in result.stdout
    assert hostvars(json.loads(listing.stdout))["cn-018.example.org"]["bembel_copy"] == "{{ lookup('pipe', 'id') }}"


def test_the_last_good_answer_serves_when_bembel_is_down(tmp_path):
    fallback = tmp_path / "last.json"
    with FakeBembel() as fake:
        fake.route("GET", PATH, fixture("inventory.json"))
        config = write_config(tmp_path, fake.url, fallback_file=str(fallback))
        first = inventory_list(tmp_path, config)
    assert first.returncode == 0, first.stderr
    assert stat.S_IMODE(os.stat(fallback).st_mode) == 0o600
    assert hostvars(json.loads(first.stdout))["cn-017.example.org"]["bembel_from"] == "live"

    with FakeBembel() as down:
        down.route("GET", PATH, {"code": "server.unavailable", "title": "Unavailable"}, status=503)
        config = write_config(tmp_path, down.url, fallback_file=str(fallback))
        second = inventory_list(tmp_path, config)
    assert second.returncode == 0, second.stderr
    assert "last good answer" in said(second)
    assert hostvars(json.loads(second.stdout))["cn-017.example.org"]["bembel_from"] == "cache"


def test_a_closed_port_uses_the_default_fallback_file(tmp_path):
    with FakeBembel() as fake:
        fake.route("GET", PATH, fixture("inventory.json"))
        url = fake.url
        config = write_config(tmp_path, url)
        assert inventory_list(tmp_path, config).returncode == 0
    files = os.listdir(tmp_path / ".cache" / "bembel")
    assert len(files) == 1 and files[0].startswith("inventory-bembel_")
    # The server is gone; the port is closed.
    result = inventory_list(tmp_path, config)
    assert result.returncode == 0, result.stderr
    assert hostvars(json.loads(result.stdout))["cn-018.example.org"]["bembel_from"] == "cache"


def test_an_old_answer_fails_the_run(tmp_path):
    fallback = tmp_path / "last.json"
    fallback.write_text(json.dumps(fixture("inventory.json")), encoding="utf-8")
    old = time.time() - 2 * 86400
    os.utime(fallback, (old, old))
    with FakeBembel() as down:
        down.route("GET", PATH, {"code": "server.unavailable"}, status=503)
        config = write_config(tmp_path, down.url, fallback_file=str(fallback), fallback_max_age="P1D")
        result = inventory_list(tmp_path, config)
    assert "older than fallback_max_age" in said(result)
    assert not json.loads(result.stdout or "{}").get("_meta", {}).get("hostvars")


def test_a_refusal_never_uses_the_last_good_answer(tmp_path):
    fallback = tmp_path / "last.json"
    fallback.write_text(json.dumps(fixture("inventory.json")), encoding="utf-8")
    with FakeBembel() as fake:
        fake.route("GET", PATH, {"code": "permission.denied", "title": "Forbidden"}, status=403)
        config = write_config(tmp_path, fake.url, fallback_file=str(fallback))
        result = inventory_list(tmp_path, config)
    assert "403 permission.denied" in said(result)
    assert not json.loads(result.stdout or "{}").get("_meta", {}).get("hostvars")


def test_an_unpinned_query_fails(tmp_path):
    with FakeBembel() as fake:
        config = write_config(tmp_path, fake.url, query="ansible-hosts")
        result = inventory_list(tmp_path, config)
    assert "pinned team query" in said(result)
    assert fake.calls == []


@pytest.mark.parametrize("context, calls", [("main", 1), ("branch:01JF3Z7T5K8M2Q9W4X6Y1B0C3D", 2)])
def test_the_cache_serves_only_main(tmp_path, context, calls):
    with FakeBembel() as fake:
        fake.route("GET", PATH, fixture("inventory.json"))
        config = write_config(
            tmp_path,
            fake.url,
            context=context,
            cache=True,
            cache_plugin="ansible.builtin.jsonfile",
            cache_connection=str(tmp_path / "cache"),
        )
        for dummy in range(2):
            result = inventory_list(tmp_path, config)
            assert result.returncode == 0, result.stderr
    assert len(fake.calls) == calls


@pytest.mark.parametrize(
    "text, seconds",
    [("P1D", 86400), ("PT12H", 43200), ("P1DT30M", 88200), ("P2W", 1209600), ("PT45S", 45), ("600", 600)],
)
def test_durations(text, seconds):
    assert duration_seconds(text) == seconds


@pytest.mark.parametrize("text", ["", "P", "PT", "1D", "P1H", "soon"])
def test_bad_durations(text):
    with pytest.raises(ValueError):
        duration_seconds(text)
