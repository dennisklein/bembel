#!/usr/bin/env bash
# Runs one bembel command in a new pod with the pod template of the
# Deployment. Use it while the Deployment has 0 replicas, for example in a
# restore. See the design page "Operations", section "Backup and restore".
#
#   deploy/helm/run-once.sh admin restore-finish
#   deploy/helm/run-once.sh --owner migrate status
#
# --owner: the account of the migrations. Default: the account of the
# server. BEMBEL_DEPLOYMENT sets the Deployment (default bembel),
# BEMBEL_NAMESPACE the namespace (default: the namespace of the context).
set -euo pipefail

deployment="${BEMBEL_DEPLOYMENT:-bembel}"
ns=()
if [ -n "${BEMBEL_NAMESPACE:-}" ]; then
  ns=(--namespace "$BEMBEL_NAMESPACE")
fi
source=bembel
if [ "${1:-}" = --owner ]; then
  source=migrate
  shift
fi
if [ $# -eq 0 ]; then
  echo "usage: run-once.sh [--owner] <command>..." >&2
  exit 2
fi
for tool in kubectl jq; do
  command -v "$tool" >/dev/null || { echo "run-once: $tool is required" >&2; exit 1; }
done

pod="$deployment-once-$(date +%s)"
args="$(jq --null-input --compact-output '$ARGS.positional' --args "$@")"

# The pod has no labels: no Service sends traffic to it. The init
# containers do not run; the migrate container gives only its account.
kubectl "${ns[@]}" get deployment "$deployment" --output json \
  | jq --arg pod "$pod" --arg source "$source" --argjson args "$args" '
      .spec.template.spec as $spec
      | ([$spec.initContainers[]?, $spec.containers[]]
         | map(select(.name == $source)) | first) as $c
      | {apiVersion: "v1", kind: "Pod",
         metadata: {name: $pod},
         spec: ($spec
           | del(.initContainers, .topologySpreadConstraints)
           | .restartPolicy = "Never"
           | .containers = [$c
               | .name = "bembel"
               | .args = $args
               | del(.ports, .startupProbe, .livenessProbe, .readinessProbe, .lifecycle)])}' \
  | kubectl "${ns[@]}" apply --filename - >/dev/null
trap 'kubectl "${ns[@]}" delete pod "$pod" --wait=false >/dev/null 2>&1 || true' EXIT

phase=Pending
for _ in $(seq 300); do
  phase="$(kubectl "${ns[@]}" get pod "$pod" --output 'jsonpath={.status.phase}')"
  case "$phase" in Succeeded | Failed) break ;; esac
  sleep 2
done
kubectl "${ns[@]}" logs "pod/$pod" --container bembel || true
case "$phase" in
  Succeeded) ;;
  Failed) echo "run-once: the command failed" >&2; exit 1 ;;
  *) echo "run-once: the pod is still $phase after 10 minutes" >&2; exit 1 ;;
esac
