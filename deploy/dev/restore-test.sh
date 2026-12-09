#!/usr/bin/env bash
# Backup and restore test of the kind cluster bembel-dev that up.sh makes:
# cert-manager, the barman-cloud plugin and an S3 store, a base backup and
# the WAL archive, a point-in-time recovery into a new cluster,
# `bembel admin restore-finish`, then the smoke test.
# See the design page "Operations", section "Backup and restore".
# Run it once on a new cluster from up.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."

CERT_MANAGER_VERSION=1.21.3
BARMAN_CLOUD_VERSION=0.16.0
SOURCE=bembel-db
TARGET=bembel-db-r1
BUCKET=bembel-backup
CHART=(deploy/helm/bembel --values deploy/dev/values.yaml --values deploy/dev/backup-values.yaml)

step() { printf '\n== restore-test: %s\n' "$*"; }
fail() { printf 'restore-test: FAIL  %s\n' "$*" >&2; exit 1; }
ok() { printf 'restore-test: ok    %s\n' "$*"; }

# Waits until the command prints the value, for at most $1 seconds.
wait_for() {
  local seconds="$1" want="$2"
  shift 2
  local end=$((SECONDS + seconds)) got=""
  while [ "$SECONDS" -lt "$end" ]; do
    got="$("$@" 2>/dev/null || true)"
    [ "$got" = "$want" ] && return 0
    sleep 5
  done
  echo "restore-test: '$*' gives '$got', expected '$want'" >&2
  return 1
}

primary() {
  kubectl get pod --selector "cnpg.io/cluster=$1,cnpg.io/instanceRole=primary" \
    --output 'jsonpath={.items[0].metadata.name}'
}

# One SQL statement as the superuser, in the database postgres.
sql() {
  kubectl exec "$(primary "$1")" --container postgres -- \
    psql --no-psqlrc --quiet --tuples-only --no-align -v ON_ERROR_STOP=1 --command "$2"
}

# Closes the current WAL file and waits until it is in the archive.
# Prints the name of the file.
archive() {
  local wal
  wal="$(sql "$1" "SELECT pg_walfile_name(pg_switch_wal())")"
  wait_for 300 t sql "$1" "SELECT coalesce(last_archived_wal >= '$wal', false) FROM pg_stat_archiver" >&2 || return 1
  echo "$wal"
}

for tool in kubectl helm jq; do
  command -v "$tool" >/dev/null || { echo "restore-test: $tool is required" >&2; exit 1; }
done
kubectl config use-context kind-bembel-dev >/dev/null
if kubectl get "clusters.postgresql.cnpg.io/$TARGET" >/dev/null 2>&1; then
  fail "the cluster $TARGET exists; make a new cluster with down.sh and up.sh"
fi

step "1/7 cert-manager $CERT_MANAGER_VERSION"
kubectl apply --server-side --force-conflicts \
  --filename "https://github.com/cert-manager/cert-manager/releases/download/v$CERT_MANAGER_VERSION/cert-manager.yaml" >/dev/null
kubectl --namespace cert-manager wait deployment --all --for condition=Available --timeout 5m

step "2/7 barman-cloud plugin $BARMAN_CLOUD_VERSION"
kubectl apply --server-side --force-conflicts \
  --filename "https://github.com/cloudnative-pg/plugin-barman-cloud/releases/download/v$BARMAN_CLOUD_VERSION/manifest.yaml" >/dev/null
kubectl --namespace cnpg-system rollout status deployment/barman-cloud --timeout 5m

step "3/7 S3 store with the bucket $BUCKET"
kubectl apply --filename deploy/dev/seaweedfs.yaml >/dev/null
kubectl --namespace s3 rollout status deployment/seaweedfs --timeout 5m
bucket() {
  kubectl --namespace s3 exec deployment/seaweedfs -- sh -c \
    "echo 's3.bucket.create -name $BUCKET -owner bembel' | weed shell -master=localhost:9333 -filer=localhost:8888 >/dev/null 2>&1; echo 's3.bucket.list' | weed shell -master=localhost:9333 -filer=localhost:8888 2>/dev/null" \
    | grep -qw "$BUCKET" && echo yes
}
wait_for 120 yes bucket
kubectl create secret generic bembel-s3 \
  --from-literal=ACCESS_KEY_ID=bembel-dev \
  --from-literal=ACCESS_SECRET_KEY=bembel-dev-secret-key \
  --dry-run=client --output yaml | kubectl apply --filename - >/dev/null
ok "the bucket $BUCKET"

step "4/7 base backup of $SOURCE"
helm upgrade bembel "${CHART[@]}" --wait --timeout 10m
# The operator restarts the instance with the barman-cloud sidecar. A
# backup before the restart fails: the old instance has no plugin.
sidecar() {
  kubectl get pod "$(primary "$SOURCE")" --output 'jsonpath={.spec.initContainers[*].name}' \
    | tr ' ' '\n' | grep -qx plugin-barman-cloud && echo yes
}
wait_for 600 yes sidecar
wait_for 600 True kubectl get pod "$(primary "$SOURCE")" \
  --output 'jsonpath={.status.conditions[?(@.type=="Ready")].status}'
wait_for 600 "Cluster in healthy state" kubectl get "clusters.postgresql.cnpg.io/$SOURCE" \
  --output 'jsonpath={.status.phase}'
archive "$SOURCE"
ok "$SOURCE archives WAL through the plugin"
backup="$SOURCE-test-$(date +%s)"
kubectl apply --filename - >/dev/null <<EOF
apiVersion: postgresql.cnpg.io/v1
kind: Backup
metadata:
  name: $backup
spec:
  cluster: {name: $SOURCE}
  method: plugin
  pluginConfiguration: {name: barman-cloud.cloudnative-pg.io}
EOF
wait_for 600 completed kubectl get "backups.postgresql.cnpg.io/$backup" --output 'jsonpath={.status.phase}'
ok "the base backup $backup"

step "5/7 marks before and after the target time"
sql "$SOURCE" "CREATE TABLE IF NOT EXISTS restore_probe (mark text PRIMARY KEY)" >/dev/null
sql "$SOURCE" "INSERT INTO restore_probe VALUES ('before')" >/dev/null
sleep 2
target="$(sql "$SOURCE" "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')")"
sleep 2
sql "$SOURCE" "INSERT INTO restore_probe VALUES ('after')" >/dev/null
wal="$(archive "$SOURCE")"
ok "the WAL file $wal is in the archive; the target time is $target"

step "6/7 point-in-time recovery into $TARGET"
# The same values in steps 6 and 7: only replicaCount changes.
RESTORE=(
  --set "postgresql.cnpg.name=$TARGET"
  --set postgresql.cnpg.recovery.enabled=true
  --set "postgresql.cnpg.recovery.sourceName=$SOURCE"
  --set "postgresql.cnpg.recovery.targetTime=$target"
)
helm upgrade bembel "${CHART[@]}" "${RESTORE[@]}" --set replicaCount=0 --wait --timeout 10m
wait_for 900 True kubectl get "clusters.postgresql.cnpg.io/$TARGET" \
  --output 'jsonpath={.status.conditions[?(@.type=="Ready")].status}'
ok "the cluster $TARGET is ready"
marks="$(sql "$TARGET" "SELECT string_agg(mark, ',' ORDER BY mark) FROM restore_probe")"
[ "$marks" = before ] || fail "the marks in $TARGET are '$marks', expected 'before'"
ok "$TARGET has the data up to the target time and no later data"
deploy/helm/run-once.sh --owner migrate status || fail "bembel migrate status"
deploy/helm/run-once.sh admin check || fail "bembel admin check"
finish="$(deploy/helm/run-once.sh admin restore-finish)" || fail "bembel admin restore-finish"
echo "$finish"
grep -q '^landscape: space.restored at seq ' <<<"$finish" \
  || fail "restore-finish appended no space.restored event to the space landscape"
ok "bembel admin restore-finish"

step "7/7 scale up and smoke test"
helm upgrade bembel "${CHART[@]}" "${RESTORE[@]}" --wait --timeout 10m
kubectl rollout status deployment/bembel --timeout 5m
again="$(kubectl exec deployment/bembel -c bembel -- \
  bembel admin bootstrap --team infra --oidc-group bembel-admins)"
grep -q 'bootstrap ran before' <<<"$again" || fail "the team infra is not in $TARGET"
ok "the team infra of the backup owns the landscape"
deploy/dev/smoke.sh

echo "restore-test: all checks passed"
