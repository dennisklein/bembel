-- Record and word state per branch, with history.
-- See design/data-model#state-per-branch and design/data-model#history.

CREATE TABLE record (
  space      smallint NOT NULL,
  branch     uuid NOT NULL REFERENCES branch,
  thing      uuid NOT NULL REFERENCES thing,
  is_home    boolean NOT NULL,
  vals       jsonb NOT NULL,
  estimates  text[] NOT NULL DEFAULT '{}',
  sketch     boolean NOT NULL DEFAULT false,
  lc_state   text,
  deleted    boolean NOT NULL DEFAULT false,
  base       jsonb,                    -- overlay only
  base_seq   bigint,                   -- overlay only
  seq        bigint NOT NULL,
  PRIMARY KEY (space, branch, thing)
);
CREATE INDEX record_vals ON record USING gin (vals jsonb_path_ops);
CREATE INDEX record_thing ON record (thing);

CREATE TABLE record_history (
  space      smallint NOT NULL,
  branch     uuid NOT NULL,
  thing      uuid NOT NULL,
  is_home    boolean NOT NULL,
  vals       jsonb NOT NULL,
  estimates  text[] NOT NULL,
  sketch     boolean NOT NULL,
  lc_state   text,
  deleted    boolean NOT NULL,
  seqs       int8range NOT NULL,
  EXCLUDE USING gist (space WITH =, branch WITH =, thing WITH =, seqs WITH &&)
);

CREATE TABLE word (
  space      smallint NOT NULL,
  branch     uuid NOT NULL REFERENCES branch,
  name       text NOT NULL,            -- team/name
  wtype      text NOT NULL CHECK (wtype IN ('kind', 'aspect', 'list', 'rule', 'profile', 'template')),
  release    integer NOT NULL CHECK (release >= 1),
  revision   integer NOT NULL CHECK (revision >= 1),
  state      text NOT NULL CHECK (state IN ('draft', 'active', 'deprecated', 'retired')),
  published  boolean NOT NULL DEFAULT false,
  body       jsonb NOT NULL,
  base       jsonb,                    -- overlay only
  base_seq   bigint,                   -- overlay only
  seq        bigint NOT NULL,
  PRIMARY KEY (space, branch, name)
);

CREATE TABLE word_history (
  space      smallint NOT NULL,
  branch     uuid NOT NULL,
  name       text NOT NULL,
  wtype      text NOT NULL,
  release    integer NOT NULL,
  revision   integer NOT NULL,
  state      text NOT NULL,
  published  boolean NOT NULL,
  body       jsonb NOT NULL,
  seqs       int8range NOT NULL,
  EXCLUDE USING gist (space WITH =, branch WITH =, name WITH =, seqs WITH &&)
);

-- Every joined release, for pins and schemas.
CREATE TABLE word_release (
  space        smallint NOT NULL,
  name         text NOT NULL,
  release      integer NOT NULL,
  body         jsonb NOT NULL,
  translation  jsonb,                  -- steps from release - 1, Later
  PRIMARY KEY (space, name, release)
);

-- Main values of `unique: space` fields.
-- See design/primitives#constraints-the-engine-enforces.
CREATE TABLE record_unique (
  space  smallint NOT NULL,
  field  text NOT NULL,
  value  text NOT NULL,                -- canonical form
  thing  uuid NOT NULL REFERENCES thing,
  PRIMARY KEY (space, field, thing)
);
CREATE UNIQUE INDEX record_unique_value ON record_unique (space, field, value);
