# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)

from __future__ import annotations

DOCUMENTATION = r"""
name: inventory
short_description: Hosts and C(bembel_*) variables from Bembel
version_added: 0.1.0
description:
  - Reads the hosts of a pinned team query with the operation C(inventory.ansible).
  - Bembel makes the groups C(bembel_role_*), C(bembel_state_*), C(bembel_site_*) and C(bembel_group_*).
  - All values are marked unsafe, so Ansible never templates them.
  - When Bembel does not answer, the plugin reads its last good answer from O(fallback_file) if it is younger
    than O(fallback_max_age). Each host then has C(bembel_from=cache).
  - The inventory cache works only for O(context=main).
  - The configuration file name must end with C(bembel.yml) or C(bembel.yaml).
extends_documentation_fragment:
  - ansible.builtin.constructed
  - ansible.builtin.inventory_cache
options:
  plugin:
    description: The name of this plugin.
    required: true
    choices: [bembel.core.inventory]
    type: str
  url:
    description: The base URL of the Bembel instance.
    required: true
    type: str
    env:
      - name: BEMBEL_URL
  token:
    description: A token with the scope C(read).
    type: str
    env:
      - name: BEMBEL_TOKEN
  space:
    description: The space of the hosts.
    type: str
    default: cfg
    env:
      - name: BEMBEL_SPACE
  query:
    description:
      - A pinned team query, C(name@revision). It selects the hosts and names the variables.
    required: true
    type: str
    env:
      - name: BEMBEL_QUERY
  context:
    description:
      - V(main), V(branch:<id>) or V(changeset:<id>). A branch or change set context shows planned values.
    type: str
    default: main
    env:
      - name: BEMBEL_CONTEXT
  as_of:
    description: An optional RFC 3339 time.
    type: str
    env:
      - name: BEMBEL_AS_OF
  timeout:
    description: Seconds to wait for Bembel.
    type: int
    default: 30
  validate_certs:
    description: Check the TLS certificate of Bembel.
    type: bool
    default: true
  ca_path:
    description: A CA bundle for the TLS certificate of Bembel.
    type: path
  fallback_file:
    description:
      - The file of the last good answer. It has the mode C(0600).
      - Default C(~/.cache/bembel/inventory-<cache key>.json).
    type: path
  fallback_max_age:
    description: The age of O(fallback_file) up to which the plugin uses it, as an ISO 8601 duration.
    type: str
    default: P1D
"""

EXAMPLES = r"""
# inventory/bembel.yml
plugin: bembel.core.inventory
url: https://bembel.example.org
space: cfg
query: ansible-hosts@7
context: main
cache: true
cache_plugin: ansible.builtin.jsonfile
cache_connection: ~/.cache/ansible/inventory
compose:
  ansible_host: bembel_primary_address
"""

import hashlib
import json
import os
import re
import tempfile
import time

from ansible.errors import AnsibleError, AnsibleParserError
from ansible.plugins.inventory import BaseInventoryPlugin, Cacheable, Constructable
from ansible.utils.display import Display
from ansible.utils.unsafe_proxy import wrap_var

from ansible_collections.bembel.core.plugins.plugin_utils.api import (
    BembelError,
    Client,
    duration_seconds,
)

display = Display()

PINNED = re.compile(r"^[a-z0-9][a-z0-9-]*@[1-9][0-9]*$")


class InventoryModule(BaseInventoryPlugin, Constructable, Cacheable):
    NAME = "bembel.core.inventory"

    def verify_file(self, path):
        return super().verify_file(path) and path.endswith(("bembel.yml", "bembel.yaml"))

    def cache_key(self):
        """A hash of the options that select the answer."""
        parts = [self.get_option(name) or "" for name in ("url", "space", "query", "context", "as_of")]
        parts[0] = parts[0].rstrip("/")
        return "bembel_" + hashlib.sha256("\0".join(parts).encode("utf-8")).hexdigest()[:32]

    def fallback_path(self, key):
        path = self.get_option("fallback_file")
        if path:
            return os.path.expanduser(path)
        return os.path.expanduser("~/.cache/bembel/inventory-%s.json" % key)

    def parse(self, inventory, loader, path, cache=True):
        super().parse(inventory, loader, path, cache)
        self._read_config_data(path)

        query = self.get_option("query")
        if not PINNED.match(query or ""):
            raise AnsibleParserError("query must be a pinned team query name@revision, not %r" % query)
        key = self.cache_key()
        # Planned values change with each command, so only main is cached.
        use_cache = self.get_option("cache") and self.get_option("context") == "main"

        data = None
        update_cache = False
        if use_cache:
            if cache:
                try:
                    data = self._cache[key]
                except KeyError:
                    update_cache = True
            else:
                update_cache = True
        source = "live"
        if data is None:
            data, source = self.fetch(key)
            if use_cache and source == "live":
                update_cache = True
        if update_cache and source == "live":
            self._cache[key] = data

        self.populate(data, source)

    def fetch(self, key):
        client = Client(
            self.get_option("url"),
            token=self.get_option("token"),
            timeout=self.get_option("timeout"),
            validate_certs=self.get_option("validate_certs"),
            ca_path=self.get_option("ca_path"),
        )
        fallback = self.fallback_path(key)
        try:
            data = client.inventory(
                self.get_option("space"),
                self.get_option("query"),
                self.get_option("context"),
                self.get_option("as_of"),
            )
        except BembelError as e:
            if not e.retry:
                raise AnsibleError(str(e)) from e
            return self.read_fallback(fallback, e), "cache"
        if not isinstance(data, dict):
            raise AnsibleError("Bembel sent no inventory object")
        write_private(fallback, data)
        return data, "live"

    def read_fallback(self, path, error):
        max_age = duration_seconds(self.get_option("fallback_max_age"))
        try:
            age = time.time() - os.stat(path).st_mtime
            with open(path, encoding="utf-8") as f:
                data = json.load(f)
        except (OSError, ValueError):
            raise AnsibleError("%s; no last good answer in %s" % (error, path)) from error
        if age > max_age:
            raise AnsibleError(
                "%s; the last good answer in %s is %d s old, older than fallback_max_age" % (error, path, age)
            ) from error
        display.warning("%s; using the last good answer of %d s ago from %s" % (error, age, path))
        return data

    def populate(self, data, source):
        meta = data.get("_meta", {}).get("hostvars", {})
        strict = self.get_option("strict")
        groups = {name: body for name, body in data.items() if name not in ("_meta", "all")}

        for name, body in groups.items():
            group = self.inventory.add_group(wrap_var(name))
            for child in (body or {}).get("children", []):
                self.inventory.add_child(group, self.inventory.add_group(wrap_var(child)))
        for name in data.get("all", {}).get("children", []):
            if name != "ungrouped":
                self.inventory.add_group(wrap_var(name))

        hosts = set(meta)
        for body in groups.values():
            hosts.update((body or {}).get("hosts", []))
        for host in sorted(hosts):
            self.inventory.add_host(wrap_var(host))
        for name, body in groups.items():
            for host in (body or {}).get("hosts", []):
                self.inventory.add_child(wrap_var(name), wrap_var(host))

        for host in sorted(hosts):
            # Compose and keyed groups read the wrapped values too, so no
            # value of Bembel is ever templated.
            hostvars = wrap_var(dict(meta.get(host, {}), bembel_from=source))
            for var, value in hostvars.items():
                self.inventory.set_variable(host, var, value)
            self._set_composite_vars(self.get_option("compose"), hostvars, host, strict=strict)
            self._add_host_to_composed_groups(self.get_option("groups"), hostvars, host, strict=strict)
            self._add_host_to_keyed_groups(self.get_option("keyed_groups"), hostvars, host, strict=strict)


def write_private(path, data):
    """Writes JSON with the mode 0600 and an atomic rename."""
    directory = os.path.dirname(path) or "."
    try:
        os.makedirs(directory, mode=0o700, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=directory, prefix=".inventory-")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                json.dump(data, f)
                f.flush()
                os.fsync(f.fileno())
            os.chmod(tmp, 0o600)
            os.replace(tmp, path)
        except BaseException:
            os.unlink(tmp)
            raise
    except OSError as e:
        display.warning("cannot write the last good answer to %s: %s" % (path, e))
