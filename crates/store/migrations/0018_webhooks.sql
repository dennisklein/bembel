-- Webhooks: the subscriptions, a cursor for each of their spaces, and the
-- delivery log with its attempts. See design/contract#webhooks.

CREATE TABLE webhook (
  id               uuid PRIMARY KEY,
  owner            uuid NOT NULL REFERENCES subject,  -- each delivery checks its read rights
  url              text NOT NULL,
  types            text[] NOT NULL DEFAULT '{}',      -- empty: all types
  branches         text NOT NULL DEFAULT 'main' CHECK (branches IN ('main', 'all')),
  signature        text NOT NULL DEFAULT 'standard' CHECK (signature IN ('standard', 'body-hmac')),
  secret           bytea NOT NULL,                    -- sealed with webhooks.secret_key_file
  old_secret       bytea,                             -- the sealed secret before the last rotation
  old_secret_until timestamptz,                       -- deliveries also sign with it until then
  enabled          boolean NOT NULL DEFAULT true,
  disabled_reason  text,
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now()
);

-- One row for each space of a webhook. `after` is the seq of the last
-- event that the webhook delivered or passed. The sender locks the row
-- while it delivers, so one event of a space goes at a time.
CREATE TABLE webhook_space (
  webhook  uuid NOT NULL REFERENCES webhook ON DELETE CASCADE,
  space    smallint NOT NULL REFERENCES space,
  after    bigint NOT NULL,
  PRIMARY KEY (webhook, space)
);

CREATE TABLE webhook_delivery (
  id          uuid PRIMARY KEY,
  webhook     uuid NOT NULL REFERENCES webhook ON DELETE CASCADE,
  owner       uuid NOT NULL,                          -- the owner whose rights read the body
  space       smallint NOT NULL,
  seq         bigint NOT NULL,
  event_type  text NOT NULL,
  body        text NOT NULL,                          -- the CloudEvent; each attempt sends the same bytes
  manual      boolean NOT NULL DEFAULT false,         -- from webhooks.redeliver
  state       text NOT NULL CHECK (state IN ('pending', 'delivered', 'dead')),
  attempts    smallint NOT NULL DEFAULT 0,
  budget_from smallint NOT NULL DEFAULT 0,            -- attempts before the current set of 9
  next_at     timestamptz NOT NULL DEFAULT now(),
  created_at  timestamptz NOT NULL DEFAULT now(),
  done_at     timestamptz
);
CREATE INDEX webhook_delivery_list ON webhook_delivery (webhook, created_at DESC, id DESC);
CREATE INDEX webhook_delivery_open ON webhook_delivery (webhook, space) WHERE state <> 'delivered';
CREATE INDEX webhook_delivery_done ON webhook_delivery (done_at) WHERE state = 'delivered';

CREATE TABLE webhook_attempt (
  delivery     uuid NOT NULL REFERENCES webhook_delivery ON DELETE CASCADE,
  n            smallint NOT NULL,
  at           timestamptz NOT NULL,
  status       smallint,                              -- NULL: no answer
  error        text,
  duration_ms  integer NOT NULL,
  PRIMARY KEY (delivery, n)
);
