-- Outbox, idempotency keys, leases and long-running operations.
-- See design/contract and design/operations#scaling-and-workers.

CREATE TABLE outbox (
  id        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  space     smallint NOT NULL,
  seq       bigint NOT NULL,
  event     jsonb NOT NULL,             -- the CloudEvent
  at        timestamptz NOT NULL DEFAULT now(),
  done_at   timestamptz                 -- set when the workers processed the row
);
CREATE INDEX outbox_open ON outbox (id) WHERE done_at IS NULL;
CREATE INDEX outbox_done ON outbox (done_at) WHERE done_at IS NOT NULL;

-- Keys live 24 hours. See design/contract#idempotency.
CREATE TABLE idempotency_key (
  subject      uuid NOT NULL,
  key          text NOT NULL CHECK (length(key) BETWEEN 8 AND 255),
  fingerprint  bytea NOT NULL,          -- SHA-256 of method, path and canonical body
  status       integer,                 -- NULL while the first call runs
  answer       jsonb,
  created_at   timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (subject, key)
);
CREATE INDEX idempotency_key_age ON idempotency_key (created_at);

-- A lease coordinates one unit of work between the replicas.
CREATE TABLE job_lease (
  name        text PRIMARY KEY,
  holder      text NOT NULL,
  generation  bigint NOT NULL DEFAULT 1,
  expires_at  timestamptz NOT NULL
);

-- Work that runs longer than a call: /v1/operations/{op}.
CREATE TABLE operation (
  id          uuid PRIMARY KEY,
  owner       uuid NOT NULL,            -- subject
  name        text NOT NULL,            -- registry name, for example imports.create
  space       smallint,
  state       text NOT NULL CHECK (state IN ('pending', 'running', 'done', 'failed')),
  progress    jsonb NOT NULL DEFAULT '{}',
  input       bytea,
  result      jsonb,
  problem     jsonb,
  created_at  timestamptz NOT NULL DEFAULT now(),
  updated_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX operation_open ON operation (updated_at) WHERE state IN ('pending', 'running');
CREATE INDEX operation_ended ON operation (updated_at) WHERE state IN ('done', 'failed');
