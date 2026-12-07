-- Export targets, builds, deployment reports and served serials.
-- See design/integrations#dns-and-dhcp-exports.

CREATE TABLE export_target (
  space         smallint NOT NULL REFERENCES space,
  name          text NOT NULL CHECK (name ~ '^[a-z][a-z0-9-]{0,47}$'),
  kind          text NOT NULL CHECK (kind IN ('bind', 'kea-dhcp4', 'kea-dhcp6', 'git')),
  body          jsonb NOT NULL,           -- the target declaration
  revision      integer NOT NULL DEFAULT 1,  -- the ETag
  generation    bigint NOT NULL DEFAULT 0,   -- highest built or seen
  pinned_build  uuid,
  pin_reason    text,
  built_seq     jsonb NOT NULL DEFAULT '{}', -- snapshot of the last build: space to seq
  last_pull_at  timestamptz,
  PRIMARY KEY (space, name)
);

CREATE TABLE export_build (
  id          uuid PRIMARY KEY,
  space       smallint NOT NULL,
  target      text NOT NULL,
  generation  bigint NOT NULL,
  snapshot    jsonb NOT NULL,             -- space to seq
  state       text NOT NULL CHECK (state IN ('built', 'failed')),
  manifest    jsonb,
  signature   bytea,                      -- Ed25519 over manifest.json
  bundle      bytea,                      -- bundle.tar
  report      jsonb NOT NULL DEFAULT '{}',-- held-back records, failed zones
  paths       jsonb NOT NULL DEFAULT '{}',-- git: the thing of each file, by path
  created_at  timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY (space, target) REFERENCES export_target ON DELETE CASCADE,
  UNIQUE (space, target, generation)
);

-- Deployment reports of the pullers.
CREATE TABLE export_report (
  id      bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  space   smallint NOT NULL,
  target  text NOT NULL,
  build   uuid NOT NULL,
  puller  uuid NOT NULL,                  -- service subject
  result  text NOT NULL CHECK (result IN ('ok', 'failed')),
  detail  jsonb NOT NULL DEFAULT '{}',
  at      timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY (space, target) REFERENCES export_target ON DELETE CASCADE
);
CREATE INDEX export_report_build ON export_report (build);
CREATE INDEX export_build_target ON export_build (space, target, generation DESC) WHERE state = 'built';

-- The highest serial of each zone that a build made or a puller served.
CREATE TABLE export_serial (
  space   smallint NOT NULL,
  target  text NOT NULL,
  view    text NOT NULL,
  zone    text NOT NULL,
  serial  bigint NOT NULL,
  body_hash bytea,                        -- the serial goes up only when the zone body changes; NULL: unknown
  PRIMARY KEY (space, target, view, zone),
  FOREIGN KEY (space, target) REFERENCES export_target ON DELETE CASCADE
);
