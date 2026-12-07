# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)

from __future__ import annotations

DOCUMENTATION = r"""
name: facts
type: notification
short_description: Send facts and the run status to Bembel
version_added: 0.1.0
description:
  - Sends the facts of the fact map as observations with the source C(ansible), with the end time of the task.
  - At the end of the playbook, sends the aspect C(config/run) of each host - the status, the counts, the playbook
    name and the change set.
  - In check mode the plugin sends facts and no run status.
  - It finds a host by the key C(fqdn) = C(inventory_hostname).
  - It sends in batches of 500. When Bembel does not answer, or answers 401, 403 or 404, it keeps the batch in
    O(spool_dir). The next run with the same O(url), O(space) and O(token) sends it.
requirements:
  - Enable the plugin in C(callbacks_enabled).
options:
  url:
    description: The base URL of the Bembel instance.
    required: true
    type: str
    env:
      - name: BEMBEL_URL
    ini:
      - section: callback_bembel
        key: url
  token:
    description: A service token with the scope C(observe).
    required: true
    type: str
    env:
      - name: BEMBEL_TOKEN
    ini:
      - section: callback_bembel
        key: token
  space:
    description: The space of the hosts.
    type: str
    default: cfg
    env:
      - name: BEMBEL_SPACE
    ini:
      - section: callback_bembel
        key: space
  change_set:
    description: The change set of the run, sent with the run status.
    type: str
    env:
      - name: BEMBEL_CHANGE_SET
    ini:
      - section: callback_bembel
        key: change_set
  spool_dir:
    description: The directory of the batches that Bembel did not take.
    type: path
    default: ~/.cache/bembel/spool
    env:
      - name: BEMBEL_SPOOL_DIR
    ini:
      - section: callback_bembel
        key: spool_dir
  timeout:
    description: Seconds to wait for Bembel.
    type: int
    default: 30
    ini:
      - section: callback_bembel
        key: timeout
  validate_certs:
    description: Check the TLS certificate of Bembel.
    type: bool
    default: true
    env:
      - name: BEMBEL_VALIDATE_CERTS
    ini:
      - section: callback_bembel
        key: validate_certs
"""

import datetime
import hashlib
import json
import os
import tempfile
import time
import uuid

from ansible import context
from ansible.plugins.callback import CallbackBase

from ansible_collections.bembel.core.plugins.plugin_utils.api import BembelError, Client

SOURCE = "ansible"
BATCH = 500
SKIP = ("NA", "None", "")
# Bembel may take a batch with these answers later: a token gets its grant,
# a host gets its record. The batch waits in the spool.
KEEP = (401, 403, 404)


def now():
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds").replace("+00:00", "Z")


def usable(value):
    """Skips the values NA, None and the empty string."""
    return value is not None and not (isinstance(value, str) and value.strip() in SKIP)


def namespaced(facts):
    """The facts as in `ansible_facts`: without the prefix `ansible_`."""
    return {(k[len("ansible_"):] if k.startswith("ansible_") else k): v for k, v in facts.items()}


def fact_items(host, facts, as_of):
    """Maps `ansible_facts` to observation items with the default fact map."""
    key = "fqdn:%s" % host
    facts = namespaced(facts)
    items = []

    def add(field, value, **extra):
        if usable(value):
            item = {"key": key, "field": field, "value": value, "as_of": as_of}
            item.update(extra)
            items.append(item)

    distribution = facts.get("distribution")
    version = facts.get("distribution_version")
    if usable(distribution) and usable(version):
        add("config/host.os-image", "%s-%s" % (str(distribution).lower(), version))
    add("config/host.kernel", facts.get("kernel"))
    add("config/host.serial", facts.get("product_serial"))
    add("config/host.vcpus", facts.get("processor_vcpus"))
    add("config/host.memory", facts.get("memtotal_mb"))
    for name in facts.get("interfaces") or []:
        detail = facts.get(str(name).replace("-", "_").replace(".", "_"))
        if not isinstance(detail, dict):
            continue
        mac = detail.get("macaddress")
        if usable(mac) and mac != "00:00:00:00:00:00":
            add("config/interface.mac", str(mac).lower(), interface=name)
    return items


def run_status(stats):
    if stats.get("unreachable"):
        return "unreachable"
    if stats.get("failures"):
        return "failed"
    if stats.get("changed"):
        return "changed"
    return "ok"


class CallbackModule(CallbackBase):
    CALLBACK_VERSION = 2.0
    CALLBACK_TYPE = "notification"
    CALLBACK_NAME = "bembel.core.facts"
    CALLBACK_NEEDS_ENABLED = True

    def __init__(self, display=None):
        super().__init__(display=display)
        self.items = []
        self.playbook = None
        self.check_mode = False
        self.client = None

    def set_options(self, task_keys=None, var_options=None, direct=None):
        super().set_options(task_keys=task_keys, var_options=var_options, direct=direct)
        self.client = Client(
            self.get_option("url"),
            token=self.get_option("token"),
            timeout=self.get_option("timeout"),
            validate_certs=self.get_option("validate_certs"),
        )

    # Ansible events

    def v2_playbook_on_start(self, playbook):
        self.playbook = os.path.basename(playbook._file_name)
        self.check_mode = bool(context.CLIARGS.get("check", False))
        self.send_spool()

    def v2_playbook_on_play_start(self, play):
        if getattr(play, "check_mode", False):
            self.check_mode = True

    def v2_runner_on_ok(self, result):
        facts = result._result.get("ansible_facts")
        if not facts:
            return
        self.items.extend(fact_items(result._host.get_name(), facts, now()))
        if len(self.items) >= BATCH:
            self.flush()

    def v2_playbook_on_stats(self, stats):
        if not self.check_mode:
            as_of = now()
            change_set = self.get_option("change_set")
            for host in sorted(stats.processed):
                summary = stats.summarize(host)
                key = "fqdn:%s" % host
                run = {
                    "config/run.status": run_status(summary),
                    "config/run.counts": {k: summary.get(k, 0) for k in sorted(summary)},
                    "config/run.playbook": self.playbook,
                }
                if change_set:
                    run["config/run.change-set"] = change_set
                for field, value in run.items():
                    self.items.append({"key": key, "field": field, "value": value, "as_of": as_of})
        self.flush()

    # Sending

    def flush(self):
        while self.items:
            batch, self.items = self.items[:BATCH], self.items[BATCH:]
            if not self.send(batch):
                self.spool(batch)

    def send(self, batch):
        """Sends one batch. False when the batch must wait in the spool."""
        try:
            answer = self.client.post_observations(self.get_option("space"), SOURCE, batch)
        except BembelError as e:
            if e.retry or e.status in KEEP:
                self._display.warning("bembel.core.facts: %s; the batch waits in the spool" % e)
                return False
            self._display.warning("bembel.core.facts: %s; the batch is dropped" % e)
            return True
        rejected = (answer or {}).get("rejected") or []
        if rejected:
            self._display.warning("bembel.core.facts: Bembel rejected %d of %d items" % (len(rejected), len(batch)))
        return True

    def spool_dir(self):
        return os.path.expanduser(self.get_option("spool_dir"))

    def binding(self):
        """The options of a spooled batch: only a run with the same URL, space and token sends it."""
        token = self.get_option("token") or ""
        return {
            "url": (self.get_option("url") or "").rstrip("/"),
            "space": self.get_option("space"),
            "token_sha256": hashlib.sha256(token.encode("utf-8")).hexdigest(),
        }

    def spool(self, batch):
        directory = self.spool_dir()
        try:
            os.makedirs(directory, mode=0o700, exist_ok=True)
            # The name sorts by time, so the oldest batch goes first.
            name = "%020d-%s.json" % (time.time_ns(), uuid.uuid4().hex)
            fd, tmp = tempfile.mkstemp(dir=directory, prefix=".spool-")
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                json.dump(dict(self.binding(), items=batch), f)
            os.chmod(tmp, 0o600)
            os.replace(tmp, os.path.join(directory, name))
        except OSError as e:
            self._display.warning("bembel.core.facts: cannot write the spool file: %s" % e)

    def send_spool(self):
        """Sends the spooled batches of this URL, space and token, the oldest first.

        A batch of other options stays for a run with them. The first batch that must wait stops the sending.
        """
        directory = self.spool_dir()
        try:
            names = sorted(n for n in os.listdir(directory) if n.endswith(".json") and not n.startswith("."))
        except OSError:
            return
        binding = self.binding()
        for name in names:
            path = os.path.join(directory, name)
            try:
                with open(path, encoding="utf-8") as f:
                    spooled = json.load(f)
            except (OSError, ValueError):
                continue
            if not isinstance(spooled, dict) or any(spooled.get(k) != v for k, v in binding.items()):
                continue
            if not self.send(spooled.get("items") or []):
                return
            try:
                os.unlink(path)
            except OSError:
                pass
