-- Screens, saved queries and requests. See design/screens#tables.

CREATE TABLE screen (
  id          uuid PRIMARY KEY,
  owner       uuid NOT NULL,            -- person, or team for a team default
  owner_kind  text NOT NULL CHECK (owner_kind IN ('person', 'team')),
  name        text NOT NULL,
  body        jsonb NOT NULL,
  revision    integer NOT NULL DEFAULT 1,
  copied_from uuid,
  copied_revision integer,
  UNIQUE (owner, name)
);

CREATE TABLE saved_query (
  id          uuid NOT NULL,            -- stable across revisions
  owner       uuid NOT NULL,            -- person or team
  owner_kind  text NOT NULL CHECK (owner_kind IN ('person', 'team')),
  space       smallint NOT NULL REFERENCES space,
  name        text NOT NULL,
  revision    integer NOT NULL,
  body        jsonb NOT NULL,
  deleted     boolean NOT NULL DEFAULT false,  -- consumers keep their pinned revisions
  created_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (space, owner, name, revision)
);
CREATE INDEX saved_query_id ON saved_query (id, revision);
CREATE INDEX saved_query_name ON saved_query (name, space);

-- Requests to the engineers: the fifth change door.
CREATE TABLE request (
  id          uuid PRIMARY KEY,
  author      uuid NOT NULL,
  title       text NOT NULL,
  wish        text NOT NULL,
  "case"      text NOT NULL,
  state       text NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'accepted', 'done', 'declined')),
  note        text,
  created_at  timestamptz NOT NULL DEFAULT now(),
  updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE request_vote (
  request  uuid NOT NULL REFERENCES request ON DELETE CASCADE,
  subject  uuid NOT NULL,
  note     text,
  at       timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (request, subject)
);
CREATE INDEX request_state ON request (state, id);
