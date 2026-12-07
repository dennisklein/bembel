-- Observed values and open drift. See design/data-model#intended-and-observed-values.

-- Raw observations. They stay `observations.retention`.
CREATE TABLE observation (
  space        smallint NOT NULL,
  thing        uuid NOT NULL,
  field        text NOT NULL,
  source       text NOT NULL,
  value        jsonb,
  as_of        timestamptz NOT NULL,
  received_at  timestamptz NOT NULL DEFAULT now()
) PARTITION BY RANGE (received_at);   -- one partition per day
CREATE INDEX observation_thing ON observation (space, thing, field, received_at);

-- The latest value of each source. It stays until the thing retires.
CREATE TABLE observed_value (
  space        smallint NOT NULL,
  thing        uuid NOT NULL,
  field        text NOT NULL,
  source       text NOT NULL,
  value        jsonb,
  as_of        timestamptz NOT NULL,
  received_at  timestamptz NOT NULL,
  PRIMARY KEY (space, thing, field, source)
);
CREATE INDEX observed_value_field ON observed_value (space, field);

-- A field of mode `both` whose intended value in main and effective
-- observed value differ. `reported` is true when the drift gave its
-- finding, after `drift.after`.
CREATE TABLE drift (
  space     smallint NOT NULL,
  thing     uuid NOT NULL,
  field     text NOT NULL,
  intended  jsonb NOT NULL,
  observed  jsonb NOT NULL,
  source    text NOT NULL,
  as_of     timestamptz NOT NULL,
  since     timestamptz NOT NULL,
  reported  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, thing, field)
);
CREATE INDEX drift_open ON drift (space, since) WHERE NOT reported;
