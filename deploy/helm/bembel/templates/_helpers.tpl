{{/* The name of the objects of the release. */}}
{{- define "bembel.fullname" -}}
{{- if contains .Chart.Name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name .Chart.Name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{- define "bembel.selectorLabels" -}}
app.kubernetes.io/name: {{ .Chart.Name }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end -}}

{{- define "bembel.labels" -}}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" }}
{{ include "bembel.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
app.kubernetes.io/part-of: bembel
{{- end -}}

{{/* The image reference: digest over tag, tag over appVersion. */}}
{{- define "bembel.image" -}}
{{- $tag := .Values.image.tag | default .Chart.AppVersion -}}
{{- if .Values.image.digest -}}
{{- printf "%s:%s@%s" .Values.image.repository $tag .Values.image.digest -}}
{{- else -}}
{{- printf "%s:%s" .Values.image.repository $tag -}}
{{- end -}}
{{- end -}}

{{- define "bembel.cnpg" -}}
{{- eq .Values.postgresql.mode "cnpg" -}}
{{- end -}}

{{/* The secret with the runtime role of the CloudNativePG cluster. */}}
{{- define "bembel.runtimeSecret" -}}
{{- printf "%s-runtime" .Values.postgresql.cnpg.name -}}
{{- end -}}

{{/*
The database account of a container as projected volume sources.
Argument: (list $ "owner") for the migrations, (list $ "runtime") for the
server.
*/}}
{{- define "bembel.dbSources" -}}
{{- $ := index . 0 -}}
{{- $role := index . 1 -}}
{{- $pg := $.Values.postgresql -}}
{{- if eq $pg.mode "cnpg" }}
- secret:
    name: {{ ternary (printf "%s-app" $pg.cnpg.name) (include "bembel.runtimeSecret" $) (eq $role "owner") }}
    items:
      - {key: username, path: db/username}
      - {key: password, path: db/password}
- secret:
    name: {{ printf "%s-ca" $pg.cnpg.name }}
    items:
      - {key: ca.crt, path: db/ca.crt}
{{- else }}
- secret:
    name: {{ ternary $pg.external.existingSecret ($pg.external.runtimeSecret | default $pg.external.existingSecret) (eq $role "owner") }}
    items:
      - {key: username, path: db/username}
      - {key: password, path: db/password}
      - {key: ca.crt, path: db/ca.crt}
{{- end }}
{{- end -}}

{{/* The secret files that both containers read, as projected volume sources. */}}
{{- define "bembel.secretSources" -}}
{{- $v := .Values -}}
- secret:
    name: {{ $v.auth.clientSecret.existingSecret }}
    items:
      - {key: {{ $v.auth.clientSecret.key }}, path: oidc/client-secret}
- secret:
    name: {{ $v.auth.sessionKey.existingSecret }}
    items:
      - {key: {{ $v.auth.sessionKey.key }}, path: session/key}
- secret:
    name: {{ $v.exports.signingKey.existingSecret }}
    items:
      - {key: {{ $v.exports.signingKey.key }}, path: export/ed25519.pem}
{{- if $v.webhooks.secretKey.existingSecret }}
- secret:
    name: {{ $v.webhooks.secretKey.existingSecret }}
    items:
      - {key: {{ $v.webhooks.secretKey.key }}, path: webhooks/key}
{{- end }}
{{- range $name, $c := $v.credentials }}
- secret:
    name: {{ $c.existingSecret }}
    items:
      - {key: {{ $c.key }}, path: {{ printf "bembel/cred/%s" $name }}}
{{- end }}
{{- end -}}

{{/* bembel.yaml: the keys that the chart sets, then `config` over them. */}}
{{- define "bembel.config" -}}
{{- $v := .Values -}}
{{- $pg := $v.postgresql -}}
{{- $db := dict "name" "bembel" "port" 5432 "ssl_mode" "verify-full" -}}
{{- if eq $pg.mode "cnpg" -}}
{{- $_ := set $db "host" (printf "%s-rw" $pg.cnpg.name) -}}
{{- else -}}
{{- $_ := set $db "host" $pg.external.host -}}
{{- $_ := set $db "port" ($pg.external.port | int) -}}
{{- $_ := set $db "name" $pg.external.name -}}
{{- $_ := set $db "ssl_mode" $pg.external.sslMode -}}
{{- end -}}
{{- $_ := set $db "user_file" "/run/secrets/db/username" -}}
{{- $_ := set $db "password_file" "/run/secrets/db/password" -}}
{{- $_ := set $db "ssl_root_cert_file" "/run/secrets/db/ca.crt" -}}
{{- $credentials := dict -}}
{{- range $name, $c := $v.credentials -}}
{{- $_ := set $credentials $name (dict "file" (printf "/run/secrets/bembel/cred/%s" $name) "allowed_hosts" $c.allowedHosts "spaces" $c.spaces) -}}
{{- end -}}
{{- $base := dict
  "instance" $v.instance
  "public_url" $v.publicUrl
  "listen" ":8080"
  "metrics_listen" ":9090"
  "db" $db
  "auth" (dict
    "issuer" $v.auth.issuer
    "client_id" $v.auth.clientId
    "client_secret_file" "/run/secrets/oidc/client-secret"
    "session_key_file" "/run/secrets/session/key")
  "exports" (dict
    "signing_key_file" "/run/secrets/export/ed25519.pem"
    "key_id" $v.exports.signingKey.keyId)
  "credentials" $credentials
  "outbound" (dict
    "allow_private" $v.outbound.allowPrivate
    "deny" $v.outbound.deny)
-}}
{{- if $v.webhooks.secretKey.existingSecret -}}
{{- $_ := set $base "webhooks" (dict "secret_key_file" "/run/secrets/webhooks/key") -}}
{{- end -}}
{{- toYaml (mustMergeOverwrite $base (deepCopy $v.config)) -}}
{{- end -}}

{{/* The pod security context of all pods. */}}
{{- define "bembel.podSecurityContext" -}}
runAsNonRoot: true
runAsUser: 65532
runAsGroup: 65532
fsGroup: 65532
seccompProfile: {type: RuntimeDefault}
{{- end -}}

{{/* The security context of all containers. */}}
{{- define "bembel.securityContext" -}}
allowPrivilegeEscalation: false
readOnlyRootFilesystem: true
runAsNonRoot: true
capabilities: {drop: [ALL]}
seccompProfile: {type: RuntimeDefault}
{{- end -}}
