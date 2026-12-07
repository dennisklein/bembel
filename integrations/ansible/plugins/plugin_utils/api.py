# Copyright Bembel contributors
# Apache License 2.0 (see https://www.apache.org/licenses/LICENSE-2.0)
"""HTTP calls to the Bembel API for the plugins of the collection."""

from __future__ import annotations

import json
import re
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlencode

from ansible.module_utils.urls import open_url

USER_AGENT = "bembel.core/0.1.0"


class BembelError(Exception):
    """A call failed. `retry` is true when Bembel did not answer."""

    def __init__(self, message, status=None, retry=False):
        super().__init__(message)
        self.status = status
        self.retry = retry


class Client:
    """A small client for the operations that the plugins call."""

    def __init__(self, url, token=None, timeout=30, validate_certs=True, ca_path=None):
        if not url:
            raise BembelError("the option url is required")
        self.url = url.rstrip("/")
        self.token = token
        self.timeout = timeout
        self.validate_certs = validate_certs
        self.ca_path = ca_path

    def call(self, method, path, query=None, body=None):
        """Calls `/v1<path>` and returns the decoded JSON answer, or None."""
        url = self.url + "/v1" + path
        if query:
            url += "?" + urlencode({k: v for k, v in query.items() if v not in (None, "")})
        headers = {"Accept": "application/json", "User-Agent": USER_AGENT}
        if self.token:
            headers["Authorization"] = "Bearer " + self.token
        data = None
        if body is not None:
            data = json.dumps(body, separators=(",", ":")).encode("utf-8")
            headers["Content-Type"] = "application/json"
        try:
            answer = open_url(
                url,
                data=data,
                method=method,
                headers=headers,
                timeout=self.timeout,
                validate_certs=self.validate_certs,
                ca_path=self.ca_path,
                follow_redirects="none",
                http_agent=USER_AGENT,
            )
            text = answer.read()
        except HTTPError as e:
            raise BembelError(problem_text(e), status=e.code, retry=e.code >= 500 or e.code == 429) from e
        except (URLError, OSError, TimeoutError) as e:
            raise BembelError("Bembel does not answer: %s" % e, retry=True) from e
        if not text:
            return None
        try:
            return json.loads(text)
        except ValueError as e:
            raise BembelError("Bembel sent no JSON: %s" % e, retry=True) from e

    def inventory(self, space, query, context="main", as_of=None):
        return self.call(
            "GET",
            "/spaces/%s/inventory/ansible" % quote(space, safe=""),
            {"query": query, "context": context, "as_of": as_of},
        )

    def inventory_host(self, space, name, query, context="main"):
        return self.call(
            "GET",
            "/spaces/%s/inventory/ansible/hosts/%s" % (quote(space, safe=""), quote(name, safe="")),
            {"query": query, "context": context},
        )

    def post_observations(self, space, source, items):
        return self.call(
            "POST",
            "/spaces/%s/observations" % quote(space, safe=""),
            body={"source": source, "items": items},
        )


def problem_text(error):
    """The text of an `application/problem+json` answer."""
    try:
        problem = json.loads(error.read() or b"{}")
    except (ValueError, OSError, AttributeError):
        problem = {}
    code = problem.get("code") or "http-%s" % error.code
    detail = problem.get("detail") or problem.get("title") or error.reason
    return "Bembel answered %s %s: %s" % (error.code, code, detail)


_DURATION = re.compile(
    r"^P(?:(?P<weeks>\d+)W)?(?:(?P<days>\d+)D)?"
    r"(?:T(?:(?P<hours>\d+)H)?(?:(?P<minutes>\d+)M)?(?:(?P<seconds>\d+)S)?)?$"
)


def duration_seconds(text):
    """Seconds of an ISO 8601 duration such as `P1D` or `PT12H`, or of a number."""
    text = str(text).strip()
    if text.isdigit():
        return int(text)
    match = _DURATION.match(text.upper())
    if not match or text.upper() in ("P", "PT") or text.upper().endswith("T"):
        raise ValueError("%r is no ISO 8601 duration" % text)
    parts = {k: int(v or 0) for k, v in match.groupdict().items()}
    return (
        parts["weeks"] * 604800
        + parts["days"] * 86400
        + parts["hours"] * 3600
        + parts["minutes"] * 60
        + parts["seconds"]
    )
