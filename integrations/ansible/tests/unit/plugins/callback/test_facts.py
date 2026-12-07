# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)

from __future__ import annotations

import json
import os
import stat

import pytest

from ansible_collections.bembel.core.plugins.callback.facts import (
    BATCH,
    CallbackModule,
    fact_items,
    run_status,
)
from ansible_collections.bembel.core.plugins.plugin_utils.api import BembelError
from ansible_collections.bembel.core.tests.unit.fake_bembel import FakeBembel, ansible

PATH = "/v1/spaces/cfg/observations"
AS_OF = "2026-01-31T12:00:00Z"

PLAYBOOK = """
- hosts: cn-017.example.org
  gather_facts: false
  tasks:
    - name: Facts as the setup module gives them
      ansible.builtin.set_fact:
        ansible_distribution: Rocky
        ansible_distribution_version: "9.5"
        ansible_kernel: 5.14.0-503.el9.x86_64
        ansible_product_serial: NA
        ansible_processor_vcpus: 64
        ansible_memtotal_mb: 515702
        ansible_interfaces: [lo, eno1, ib0]
        ansible_lo: {device: lo}
        ansible_eno1: {device: eno1, macaddress: "00:00:5E:00:53:22"}
        ansible_ib0: {device: ib0, macaddress: ""}
    - name: A change
      ansible.builtin.command: "true"
      changed_when: true
"""


def run_playbook(tmp_path, url, *extra, env=None):
    (tmp_path / "play.yml").write_text(PLAYBOOK, encoding="utf-8")
    (tmp_path / "hosts.ini").write_text("cn-017.example.org ansible_connection=local\n", encoding="utf-8")
    full = {
        "ANSIBLE_CALLBACKS_ENABLED": "bembel.core.facts",
        "BEMBEL_URL": url,
        "BEMBEL_TOKEN": "bmb_svc_test",
        "BEMBEL_SPOOL_DIR": str(tmp_path / "spool"),
        "HOME": str(tmp_path),
    }
    full.update(env or {})
    result = ansible("ansible-playbook", ["-i", "hosts.ini", "play.yml", *extra], full, str(tmp_path))
    if result is None:
        pytest.skip("ansible-playbook is not installed")
    assert result.returncode == 0, result.stdout + result.stderr
    return result


def items_of(fake):
    return [item for call in fake.calls if call["path"] == PATH for item in call["body"]["items"]]


def by_field(items):
    return {item["field"]: item for item in items}


def test_a_run_sends_the_facts_and_the_status(tmp_path):
    with FakeBembel() as fake:
        fake.route("POST", PATH, {"accepted": 10, "rejected": []})
        run_playbook(tmp_path, fake.url, env={"BEMBEL_CHANGE_SET": "cs_01JF3Z7T5K8M2Q9W4X6Y1B0C3D"})
    call = fake.calls[0]
    assert call["headers"]["Authorization"] == "Bearer bmb_svc_test"
    assert call["body"]["source"] == "ansible"
    items = items_of(fake)
    assert {item["key"] for item in items} == {"fqdn:cn-017.example.org"}
    fields = by_field(items)
    assert fields["config/host.os-image"]["value"] == "rocky-9.5"
    assert fields["config/host.kernel"]["value"] == "5.14.0-503.el9.x86_64"
    assert fields["config/host.vcpus"]["value"] == 64
    assert fields["config/host.memory"]["value"] == 515702
    assert fields["config/interface.mac"] == {
        "key": "fqdn:cn-017.example.org",
        "field": "config/interface.mac",
        "value": "00:00:5e:00:53:22",
        "interface": "eno1",
        "as_of": fields["config/interface.mac"]["as_of"],
    }
    assert "config/host.serial" not in fields
    assert fields["config/run.status"]["value"] == "changed"
    assert fields["config/run.counts"]["value"]["changed"] == 1
    assert fields["config/run.playbook"]["value"] == "play.yml"
    assert fields["config/run.change-set"]["value"] == "cs_01JF3Z7T5K8M2Q9W4X6Y1B0C3D"
    assert all(item["as_of"].endswith("Z") for item in items)


def test_check_mode_sends_no_run_status(tmp_path):
    with FakeBembel() as fake:
        fake.route("POST", PATH, {"accepted": 5, "rejected": []})
        run_playbook(tmp_path, fake.url, "--check")
    fields = by_field(items_of(fake))
    assert "config/host.kernel" in fields
    assert not [field for field in fields if field.startswith("config/run.")]


def test_a_batch_waits_in_the_spool_until_bembel_answers(tmp_path):
    with FakeBembel() as fake:
        fake.route("POST", PATH, {"code": "server.unavailable"}, status=503)
        first = run_playbook(tmp_path, fake.url)
        assert "waits in the spool" in " ".join((first.stdout + first.stderr).split())
        spool = tmp_path / "spool"
        files = os.listdir(spool)
        assert len(files) == 1
        assert stat.S_IMODE(os.stat(spool / files[0]).st_mode) == 0o600
        spooled = json.loads((spool / files[0]).read_text(encoding="utf-8"))
        assert spooled["url"] == fake.url
        assert spooled["space"] == "cfg"
        assert "bmb_svc_test" not in json.dumps(spooled)

        down = len(fake.calls)
        fake.route("POST", PATH, {"accepted": 1, "rejected": []})
        run_playbook(tmp_path, fake.url)
    assert os.listdir(spool) == []
    posts = [call for call in fake.calls[down:] if call["path"] == PATH]
    assert len(posts) == 2
    assert posts[0]["body"]["items"] == json.loads(json.dumps(posts[0]["body"]["items"]))
    assert by_field(posts[0]["body"]["items"])["config/run.status"]["value"] == "changed"


def test_fact_names_with_and_without_prefix():
    plain = fact_items("h.example.org", {"kernel": "6.1", "distribution": "Debian", "distribution_version": "12"}, AS_OF)
    prefixed = fact_items(
        "h.example.org",
        {"ansible_kernel": "6.1", "ansible_distribution": "Debian", "ansible_distribution_version": "12"},
        AS_OF,
    )
    assert plain == prefixed
    assert by_field(plain)["config/host.os-image"]["value"] == "debian-12"


@pytest.mark.parametrize("value", [None, "NA", "None", "", "  "])
def test_empty_values_are_skipped(value):
    assert fact_items("h.example.org", {"kernel": value, "product_serial": value}, AS_OF) == []


def test_dashes_in_interface_names():
    items = fact_items(
        "h.example.org",
        {"interfaces": ["br-data"], "br_data": {"macaddress": "00:00:5e:00:53:01"}},
        AS_OF,
    )
    assert items[0]["interface"] == "br-data"


@pytest.mark.parametrize(
    "stats, status",
    [
        ({"ok": 3}, "ok"),
        ({"ok": 3, "changed": 1}, "changed"),
        ({"ok": 3, "changed": 1, "failures": 1}, "failed"),
        ({"failures": 1, "unreachable": 1}, "unreachable"),
    ],
)
def test_run_status(stats, status):
    assert run_status(stats) == status


class FakeClient:
    def __init__(self, fail=False, error=None):
        self.batches = []
        self.error = error or (BembelError("down", retry=True) if fail else None)

    def post_observations(self, space, source, items):
        if self.error:
            raise self.error
        self.batches.append(list(items))
        return {"accepted": len(items), "rejected": []}


def callback(tmp_path, client, **options):
    plugin = CallbackModule()
    full = {
        "url": "https://bembel.example.org",
        "token": "bmb_svc_test",
        "space": "cfg",
        "spool_dir": str(tmp_path / "spool"),
        "change_set": None,
    }
    full.update(options)
    plugin.get_option = full.get
    plugin.client = client
    return plugin


def test_batches_hold_at_most_500_items(tmp_path):
    client = FakeClient()
    plugin = callback(tmp_path, client)
    plugin.items = [{"key": "fqdn:h%d.example.org" % n, "field": "config/host.kernel", "value": "6.1"} for n in range(1201)]
    plugin.flush()
    assert [len(batch) for batch in client.batches] == [BATCH, BATCH, 201]


def test_spooled_batches_go_first_and_in_order(tmp_path):
    down = callback(tmp_path, FakeClient(fail=True))
    down.items = [{"n": 1}]
    down.flush()
    down.items = [{"n": 2}]
    down.flush()
    client = FakeClient()
    up = callback(tmp_path, client)
    up.send_spool()
    assert client.batches == [[{"n": 1}], [{"n": 2}]]


def test_a_spooled_batch_goes_only_with_its_url_space_and_token(tmp_path):
    down = callback(tmp_path, FakeClient(fail=True), space="lab")
    down.items = [{"n": 1}]
    down.flush()
    for other in (
        {"space": "cfg"},
        {"space": "lab", "url": "https://other.example.org"},
        {"space": "lab", "token": "bmb_svc_other"},
    ):
        client = FakeClient()
        callback(tmp_path, client, **other).send_spool()
        assert client.batches == []
    assert len(os.listdir(tmp_path / "spool")) == 1

    client = FakeClient()
    callback(tmp_path, client, space="lab", url="https://bembel.example.org/").send_spool()
    assert client.batches == [[{"n": 1}]]
    assert os.listdir(tmp_path / "spool") == []


@pytest.mark.parametrize("status", [401, 403, 404])
def test_a_refused_batch_stays_in_the_spool(tmp_path, status):
    down = callback(tmp_path, FakeClient(fail=True))
    down.items = [{"n": 1}]
    down.flush()
    refused = FakeClient(error=BembelError("Bembel answered %d" % status, status=status))
    callback(tmp_path, refused).send_spool()
    assert len(os.listdir(tmp_path / "spool")) == 1

    # A live batch with the same answer waits in the spool too.
    live = callback(tmp_path, refused)
    live.items = [{"n": 2}]
    live.flush()
    assert len(os.listdir(tmp_path / "spool")) == 2

    client = FakeClient()
    callback(tmp_path, client).send_spool()
    assert client.batches == [[{"n": 1}], [{"n": 2}]]


def test_a_malformed_batch_is_dropped(tmp_path):
    down = callback(tmp_path, FakeClient(fail=True))
    down.items = [{"n": 1}]
    down.flush()
    bad = FakeClient(error=BembelError("Bembel answered 422", status=422))
    callback(tmp_path, bad).send_spool()
    assert os.listdir(tmp_path / "spool") == []
