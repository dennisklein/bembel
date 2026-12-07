#!/usr/bin/env bash
# Smoke test of the kind cluster bembel-dev that up.sh makes: probes,
# helm test, the first team, the stored state, default deny, the UI and
# the OIDC login. Exits non-zero at the first failed check.
set -euo pipefail
cd "$(dirname "$0")/../.."

BASE=http://localhost:8080
ISSUER=http://localhost:8180/realms/dev

ok() { printf 'smoke: ok    %s\n' "$*"; }
fail() { printf 'smoke: FAIL  %s\n' "$*" >&2; exit 1; }
get() { curl --fail --silent --show-error --retry 30 --retry-delay 2 --retry-all-errors "$@"; }

kubectl config use-context kind-bembel-dev >/dev/null

get "$BASE/livez" >/dev/null || fail "/livez does not answer"
get "$BASE/readyz" >/dev/null || fail "/readyz does not answer"
ok "the probes answer on $BASE"

helm test bembel --timeout 5m >/dev/null || fail "helm test bembel"
ok "helm test bembel"

# A second bootstrap with the same team changes nothing and succeeds.
kubectl exec deployment/bembel -c bembel -- \
  bembel admin bootstrap --team infra --oidc-group bembel-admins >/dev/null \
  || fail "bembel admin bootstrap"
ok "the team infra owns the landscape"

kubectl exec deployment/bembel -c bembel -- bembel admin check \
  || fail "bembel admin check"
ok "bembel admin check"

code="$(curl --silent --output /dev/null --write-out '%{http_code}' "$BASE/v1/me")"
[ "$code" = 401 ] || fail "GET /v1/me without a token gives $code, expected 401"
ok "default deny: GET /v1/me without a token gives 401"

page="$(get "$BASE/")" || fail "GET / does not answer"
grep -q '<title>Bembel</title>' <<<"$page" || fail "the image holds no UI"
ok "the UI answers on $BASE/"

discovery="$(get "$ISSUER/.well-known/openid-configuration")" \
  || fail "Keycloak gives no discovery document for $ISSUER"
grep -q "\"issuer\":\"$ISSUER\"" <<<"$discovery" || fail "the issuer of Keycloak is not $ISSUER"
ok "Keycloak serves the realm dev"

location="$(curl --silent --output /dev/null --write-out '%{redirect_url}' "$BASE/auth/login")"
case "$location" in
  "$ISSUER/protocol/openid-connect/auth?"*) ok "/auth/login sends the browser to Keycloak" ;;
  *) fail "/auth/login sends the browser to '$location'" ;;
esac

echo "smoke: all checks passed"
