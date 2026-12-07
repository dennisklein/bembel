-- Change sets, branches and the registry of things.
-- See design/branch-and-join#tables and design/data-model#things-and-the-registry.

CREATE TABLE change_set (
  id            uuid PRIMARY KEY,
  title         text NOT NULL,
  external_ref  text,
  author        uuid NOT NULL,
  acts_for      uuid,                    -- person, when the author is an agent
  created_at    timestamptz NOT NULL DEFAULT now(),
  stopped_at    timestamptz
);

CREATE TABLE branch (
  id          uuid PRIMARY KEY,
  space       smallint NOT NULL REFERENCES space,
  name        text NOT NULL CHECK (name ~ '^[a-z0-9][a-z0-9._/-]{0,63}$'),
  is_main     boolean NOT NULL,
  author      uuid,                    -- subject; NULL for main
  acts_for    uuid,                    -- person, when the author is an agent
  change_set  uuid REFERENCES change_set,
  visibility  text NOT NULL DEFAULT 'space' CHECK (visibility IN ('space', 'private')),
  state       text NOT NULL CHECK (state IN ('open', 'review', 'approved', 'joined', 'closed')),
  opened_seq  bigint NOT NULL,
  joined_seq  bigint,
  head_seq    bigint NOT NULL DEFAULT 0,  -- seq of the last event of the branch
  head_at     timestamptz,                -- time of the last command
  UNIQUE (space, name),
  UNIQUE (space, change_set)
);
CREATE UNIQUE INDEX branch_one_main ON branch (space) WHERE is_main;
CREATE INDEX branch_author ON branch (author) WHERE state IN ('open', 'review', 'approved');

CREATE TABLE thing (
  ulid         uuid PRIMARY KEY,
  id_text      text NOT NULL UNIQUE,
  home_space   smallint NOT NULL REFERENCES space,
  kind         text NOT NULL,
  state        text NOT NULL CHECK (state IN ('proposed', 'active', 'retired', 'discarded', 'merged')),
  branch       uuid REFERENCES branch,
  merged_into  uuid REFERENCES thing,     -- thing merge, Later
  CHECK ((state = 'proposed') = (branch IS NOT NULL)),
  CHECK ((state = 'merged') = (merged_into IS NOT NULL))
);
CREATE INDEX thing_kind ON thing (home_space, kind, ulid);
CREATE INDEX thing_branch ON thing (branch) WHERE branch IS NOT NULL;

CREATE TABLE thing_key (
  thing   uuid NOT NULL REFERENCES thing,
  name    text NOT NULL,
  value   text NOT NULL,               -- canonical form
  active  boolean NOT NULL,
  PRIMARY KEY (thing, name)
);
CREATE UNIQUE INDEX thing_key_unique ON thing_key (name, value) WHERE active;
