-- Holds, gates, forecasts, approvals and evidence. See design/branch-and-join#tables.

CREATE TABLE hold (
  id          uuid PRIMARY KEY,
  space       smallint NOT NULL REFERENCES space,
  pool        uuid NOT NULL,
  pool_name   text NOT NULL DEFAULT '',
  change_set  uuid REFERENCES change_set,
  branch      uuid REFERENCES branch,
  created_by  uuid NOT NULL,
  expires_at  timestamptz,                -- NULL for branch holds
  state       text NOT NULL CHECK (state IN ('active', 'converted', 'released', 'expired')),
  CHECK (num_nonnulls(change_set, branch) = 1)
);  -- the span is a row in pool_span or net_span, with hold = id
CREATE INDEX hold_change_set ON hold (change_set) WHERE change_set IS NOT NULL;
CREATE INDEX hold_branch ON hold (branch) WHERE branch IS NOT NULL;
CREATE INDEX hold_expiry ON hold (expires_at) WHERE state = 'active' AND expires_at IS NOT NULL;

CREATE TABLE gate (
  id          uuid PRIMARY KEY,
  space       smallint NOT NULL REFERENCES space,  -- the space whose join waits
  change_set  uuid REFERENCES change_set,          -- set for order gates
  gtype       text NOT NULL CHECK (gtype IN ('order', 'profile', 'check')),
  body        jsonb NOT NULL
);
CREATE INDEX gate_space ON gate (space);

CREATE TABLE forecast (
  branch      uuid NOT NULL REFERENCES branch,
  hash        bytea NOT NULL,
  result      jsonb NOT NULL,
  read_set    jsonb NOT NULL,
  counts      jsonb NOT NULL DEFAULT '{}',    -- created, changed, retired, deleted
  four_eyes   boolean NOT NULL DEFAULT false, -- the forecast needs four-eyes
  created_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (branch, hash)
);

CREATE TABLE approval (
  branch      uuid NOT NULL REFERENCES branch,
  hash        bytea NOT NULL,
  approver    uuid NOT NULL,
  accepted    jsonb NOT NULL DEFAULT '[]',  -- accepted warnings: [{thing, rule}]
  note        text,
  at          timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (branch, hash)
);

CREATE TABLE evidence (
  id      uuid PRIMARY KEY,
  branch  uuid NOT NULL REFERENCES branch,
  title   text NOT NULL,
  media   text NOT NULL CHECK (media IN ('text/plain', 'application/json', 'text/uri-list')),
  body    bytea NOT NULL CHECK (length(body) <= 1048576),
  author  uuid NOT NULL,
  at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX evidence_branch ON evidence (branch);
