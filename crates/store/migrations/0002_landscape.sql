-- Subjects, teams, spaces, grants, services, tokens and sessions.
-- See design/access#tables and design/data-model#schema-sketch.

CREATE TABLE subject (
  id           uuid PRIMARY KEY,
  kind         text NOT NULL CHECK (kind IN ('person', 'team', 'service', 'agent', 'system')),
  handle       text NOT NULL,            -- former-<8 hex> after subjects.forget
  issuer       text,                     -- persons and federated services
  external_id  text,                     -- OIDC sub
  acts_for     uuid REFERENCES subject,  -- agents only
  description  text NOT NULL DEFAULT '',
  disabled     boolean NOT NULL DEFAULT false,
  last_login   timestamptz,
  created_at   timestamptz NOT NULL DEFAULT now(),
  UNIQUE (kind, handle),
  UNIQUE (issuer, external_id),
  CHECK ((kind = 'agent') = (acts_for IS NOT NULL))
);
CREATE INDEX subject_acts_for ON subject (acts_for) WHERE acts_for IS NOT NULL;

-- A team is also a subject of kind 'team' with the same id and handle.
CREATE TABLE team (
  id          uuid PRIMARY KEY REFERENCES subject,
  handle      text NOT NULL UNIQUE CHECK (handle ~ '^[a-z][a-z0-9-]{1,31}$'),
  oidc_group  text NOT NULL UNIQUE,
  title       text NOT NULL
);

-- The teams of a person at the last login.
CREATE TABLE subject_team (
  subject  uuid NOT NULL REFERENCES subject ON DELETE CASCADE,
  team     uuid NOT NULL REFERENCES team,
  PRIMARY KEY (subject, team)
);
CREATE INDEX subject_team_team ON subject_team (team);

CREATE TABLE space (
  id            smallint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
  name          text NOT NULL UNIQUE CHECK (name ~ '^[a-z][a-z0-9-]{0,15}$'),
  title         text NOT NULL,
  kind          text NOT NULL CHECK (kind IN ('native', 'foreign', 'system')),
  owner_team    uuid NOT NULL REFERENCES team,
  packs         text[] NOT NULL DEFAULT '{}',
  settings      jsonb NOT NULL DEFAULT '{}',
  last_seq      bigint NOT NULL DEFAULT 0,
  last_at       timestamptz NOT NULL DEFAULT '-infinity',
  words_version bigint NOT NULL DEFAULT 0
);

CREATE TABLE grant_row (
  id          uuid PRIMARY KEY,
  subject     uuid NOT NULL REFERENCES subject,
  role        text NOT NULL CHECK (role IN ('viewer', 'editor', 'owner', 'admin', 'observer', 'writer', 'puller', 'enroller')),
  space       smallint REFERENCES space,  -- NULL: landscape
  targets     text[],                     -- puller: the export targets
  expires_at  timestamptz,
  created_by  uuid NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000',  -- nil: the system
  created_at  timestamptz NOT NULL DEFAULT now(),
  UNIQUE NULLS NOT DISTINCT (subject, role, space),
  CHECK (space IS NOT NULL OR role IN ('admin', 'viewer'))
);

-- A service subject with its space and the sources that it may report.
CREATE TABLE service (
  subject  uuid PRIMARY KEY REFERENCES subject,
  space    smallint NOT NULL REFERENCES space,
  sources  text[] NOT NULL DEFAULT '{}'
);

CREATE TABLE token (
  id            uuid PRIMARY KEY,
  subject       uuid NOT NULL REFERENCES subject,
  kind          text NOT NULL CHECK (kind IN ('personal', 'service', 'agent')),
  name          text NOT NULL DEFAULT '',
  hash          bytea NOT NULL UNIQUE,   -- SHA-256 of the token
  scopes        text[] NOT NULL,
  spaces        smallint[],
  record        text,                    -- one thing id, or NULL
  created_at    timestamptz NOT NULL DEFAULT now(),
  expires_at    timestamptz NOT NULL,
  last_used_at  timestamptz,
  revoked_at    timestamptz
);
CREATE INDEX token_subject ON token (subject);
CREATE INDEX token_record ON token (record) WHERE record IS NOT NULL;

-- Server-side sessions of the browser and the CLI. See design/access#login.
CREATE TABLE session (
  id            uuid PRIMARY KEY,
  hash          bytea NOT NULL UNIQUE,   -- SHA-256 of the session secret
  subject       uuid NOT NULL REFERENCES subject,
  kind          text NOT NULL CHECK (kind IN ('browser', 'cli')),
  csrf          text NOT NULL,
  oidc_tokens   bytea,                   -- AES-256-GCM
  groups_at     timestamptz NOT NULL,    -- last read of the groups claim
  created_at    timestamptz NOT NULL,
  last_seen_at  timestamptz NOT NULL,
  idle_end      timestamptz NOT NULL,
  total_end     timestamptz NOT NULL
);
CREATE INDEX session_subject ON session (subject);
CREATE INDEX session_end ON session (least(idle_end, total_end));
