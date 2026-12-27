{{- define "rchat.image" -}}
{{- with .Values.image -}}
{{- if .digest }}{{ .repository }}@{{ .digest }}{{ else }}{{ .repository }}:{{ default $.Chart.AppVersion .tag }}{{ end -}}
{{- end -}}
{{- end -}}

{{- define "rchat.secret" -}}
{{- default (printf "%s-credentials" .Release.Name) .Values.existingSecret -}}
{{- end -}}

{{- define "rchat.selector" -}}
app.kubernetes.io/name: rchat
app.kubernetes.io/instance: {{ .release | quote }}
app.kubernetes.io/component: {{ .name | quote }}
{{- end -}}

{{- define "rchat.restricted" -}}
allowPrivilegeEscalation: false
readOnlyRootFilesystem: true
capabilities: { drop: [ALL] }
{{- end -}}

{{- define "rchat.pod" -}}
automountServiceAccountToken: false
enableServiceLinks: false
securityContext:
  runAsNonRoot: true
  runAsUser: 10001
  runAsGroup: 10001
  fsGroup: 10001
  fsGroupChangePolicy: OnRootMismatch
  seccompProfile: { type: RuntimeDefault }
{{- end -}}

{{- define "rchat.router" -}}
{{- $router := .Values.router -}}
{{- $parent := or $router.gateway.create (not (empty $router.gateway.parentRefs)) -}}
{{- if and (eq $router.kind "gateway") (not $parent) -}}
  {{- fail "router.kind gateway needs router.gateway.parentRefs or router.gateway.create" -}}
{{- end -}}
{{- if ne $router.kind "auto" -}}
  {{- $router.kind -}}
{{- else if and $parent (.Capabilities.APIVersions.Has "gateway.networking.k8s.io/v1/HTTPRoute") -}}
  gateway
{{- else -}}
  ingress
{{- end -}}
{{- end -}}

{{- define "rchat.defaults" -}}
api: { replicas: 2, autoscale: { min: 2, max: 10, cpu: 70 } }
gateway: { replicas: 2, autoscale: { min: 2, max: 10, cpu: 70 } }
media: { replicas: 1 }
search: { replicas: 1 }
embeds: { replicas: 1 }
jobs: { replicas: 1 }
web: { replicas: 2, autoscale: { min: 2, max: 6, cpu: 70 } }
{{- end -}}

{{- define "rchat.nonsecret" -}}
{{- $owned := list "PORT" "SERVER_PORT" "HOST" "APP_MODE" "RCHAT_ROLES" "PUBLIC_URL" "ALLOWED_HOSTS" "PEERJS_BUILTIN" "PEERJS_PORT" "RCHAT_PEERJS" "TRUSTED_PROXIES" "TRUST_PROXY" "DATABASE_MAX_CONNECTIONS" "SQLITE_BACKUP_HOURS" "SQLITE_BACKUP_KEEP" "WS_DRAIN_SECS" "METRICS" "METRICS_PEERS" "TLS_CERT_FILE" "TLS_KEY_FILE" "RCHAT_TAGS" "RCHAT_DEDICATED" "RCHAT_REMOTE" "DATABASE_CA_FILE" "REDIS_CA_FILE" -}}
{{- range $name, $value := . -}}
  {{- if has $name $owned -}}{{ fail (printf "The chart sets %s. Remove it from env." $name) }}{{- end -}}
  {{- if regexMatch "(PASSWORD|PASSWORD_PEPPER|SECRET|TOKEN|CREDENTIALS|_KEYS?|ICE_SERVERS|DATABASE_URL|DATABASE_REPLICA_URLS|REDIS_URL|RCHAT_CONFIG_TOML|MESH_MQTT_BROKERS|WAKU_NODES)$" $name -}}
    {{- fail (printf "Keep %s in a Secret. env is stored in a public ConfigMap." $name) -}}
  {{- end -}}
{{- end -}}
{{- end -}}

{{- define "rchat.tags" -}}
{{- $out := list -}}
{{- range $k, $v := . -}}{{- $out = append $out (printf "%s=%s" $k $v) -}}{{- end -}}
{{- join "," $out -}}
{{- end -}}

{{- define "rchat.noStoreOverride" -}}
{{- range $key, $_ := . -}}
  {{- if or (hasPrefix "S3_" $key) (hasPrefix "AWS_" $key) -}}
    {{- fail (printf "Remove %s when using webIdentity" $key) -}}
  {{- end -}}
{{- end -}}
{{- end -}}
