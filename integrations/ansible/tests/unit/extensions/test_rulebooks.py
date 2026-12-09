# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)

"""The rulebooks of the collection against the webhook signatures of
Bembel. The test vector is the one of the signing tests of the server:
each receiver checks it with its own algorithm, written here again."""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
import os

import pytest
import yaml

HERE = os.path.dirname(__file__)
ROOT = os.path.join(HERE, "..", "..", "..")
RULEBOOKS = os.path.join(ROOT, "extensions", "eda", "rulebooks")

with open(os.path.join(HERE, "..", "fixtures", "webhook-vector.json"), encoding="utf-8") as f:
    VECTOR = json.load(f)


def eda_accepts(secret, header, body, algo="sha256", fmt="hex"):
    """The check of the ansible.eda.webhook source: the key is the secret
    text, an `<algo>=` prefix is dropped."""
    value = header.strip()
    if value.startswith(algo + "="):
        value = value[len(algo) + 1:]
    digest = hmac.new(secret.encode("utf-8"), body.encode("utf-8"), algo).digest()
    want = digest.hex() if fmt == "hex" else base64.b64encode(digest).decode()
    return hmac.compare_digest(value, want)


def standard_accepts(secret, headers, body):
    """The check of Standard Webhooks: the key is the Base64 part after
    `whsec_`; one of the space-separated `v1,` values must match."""
    key = base64.b64decode(secret[len("whsec_"):])
    text = "{0}.{1}.{2}".format(headers["webhook-id"], headers["webhook-timestamp"], body)
    want = base64.b64encode(hmac.new(key, text.encode("utf-8"), hashlib.sha256).digest()).decode()
    return any(
        value.startswith("v1,") and hmac.compare_digest(value[3:], want)
        for value in headers["webhook-signature"].split(" ")
    )


def semaphore_accepts(secret, header, body):
    """The HMAC check of a Semaphore integration: the bare hex digest."""
    want = hmac.new(secret.encode("utf-8"), body.encode("utf-8"), hashlib.sha256).hexdigest()
    return hmac.compare_digest(header, want)


def load(name):
    with open(os.path.join(RULEBOOKS, name), encoding="utf-8") as f:
        return yaml.safe_load(f)


def test_the_vector_passes_each_receiver():
    secret, body, headers = VECTOR["secret"], VECTOR["body"], VECTOR["headers"]
    assert standard_accepts(secret, headers, body)
    assert eda_accepts(secret, headers["x-bembel-signature"], body)
    assert semaphore_accepts(secret, headers["x-bembel-hmac-sha256"], body)
    assert headers["webhook-id"] == json.loads(body)["id"]


def test_a_changed_body_fails_each_receiver():
    secret, headers = VECTOR["secret"], VECTOR["headers"]
    body = VECTOR["body"].replace("cn-017", "cn-666")
    assert not standard_accepts(secret, headers, body)
    assert not eda_accepts(secret, headers["x-bembel-signature"], body)
    assert not semaphore_accepts(secret, headers["x-bembel-hmac-sha256"], body)


@pytest.mark.parametrize("name", ["branch_joined.yml", "branch_joined_job_template.yml"])
def test_the_rulebooks_check_the_body_hmac_of_bembel(name):
    (ruleset,) = load(name)
    (source,) = ruleset["sources"]
    webhook = source["ansible.eda.webhook"]
    assert webhook["hmac_header"] == "x-bembel-signature"
    assert (webhook["hmac_algo"], webhook["hmac_format"]) == ("sha256", "hex")
    assert webhook["hmac_secret"] == "{{ BEMBEL_WEBHOOK_SECRET }}"
    assert all("bembel.branch.joined" in rule["condition"] for rule in ruleset["rules"])


@pytest.mark.parametrize("name", ["branch_joined.yml", "branch_joined_job_template.yml"])
def test_each_rule_sets_the_event_vars_and_a_cut_list_runs_on_all_hosts(name):
    (ruleset,) = load(name)
    short, cut = ruleset["rules"]
    assert "fqdns_truncated == false" in short["condition"]
    assert "fqdns_truncated == true" in cut["condition"]
    for rule in (short, cut):
        (args,) = rule["action"].values()
        extra = args.get("extra_vars") or args["job_args"]["extra_vars"]
        assert set(extra) >= {"bembel_event_id", "bembel_event_space", "bembel_event_seq"}
    (short_args,) = short["action"].values()
    (cut_args,) = cut["action"].values()
    if "job_args" in short_args:
        assert short_args["job_args"]["limit"] == "{{ event.payload.data.fqdns | join(',') }}"
        assert "limit" not in cut_args["job_args"]
    else:
        assert short_args["extra_vars"]["bembel_event_fqdns"] == "{{ event.payload.data.fqdns }}"
        assert "bembel_event_fqdns" not in cut_args["extra_vars"]
