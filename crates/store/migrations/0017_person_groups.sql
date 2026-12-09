-- The groups claim of the last login or session refresh of a person. A new
-- team with an OIDC group takes its members from it at once. See
-- design/access#login.
ALTER TABLE subject ADD COLUMN oidc_groups text[] NOT NULL DEFAULT '{}';
