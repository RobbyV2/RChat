{{- define "rchat.config" -}}
{{- $v := .root.Values -}}
{{- $env := dict -}}
{{- range $name, $value := $v.env -}}{{- $_ := set $env $name (toString $value) -}}{{- end -}}
{{- $fixed := dict
  "HOST" "0.0.0.0" "SERVER_PORT" "3000" "PORT" "3001" "APP_MODE" "full"
  "PUBLIC_URL" $v.publicUrl "ALLOWED_HOSTS" (join "," $v.hostnames)
  "RCHAT_PEERJS" "off" "PEERJS_BUILTIN" (toString .site.single)
  "TRUSTED_PROXIES" $v.trustedProxies "TRUST_PROXY" "false"
  "RCHAT_REMOTE" (toString (or .site.remote (not (empty $v.externalPools))))
  "METRICS" (toString $v.metrics.enabled)
  "WS_DRAIN_SECS" (toString .site.drain)
  "SQLITE_BACKUP_HOURS" (toString $v.backup.sqlite.hours)
  "SQLITE_BACKUP_KEEP" (toString $v.backup.sqlite.keep) -}}
{{- if hasKey $v.roles "relay" -}}{{- $_ := set $fixed "RELAY_ENABLED" "true" -}}{{- end -}}
{{- if .site.hasSfu -}}{{- $_ := set $fixed "SFU_ENABLED" "true" -}}{{- end -}}
{{- with $v.metrics.peers -}}{{- $_ := set $fixed "METRICS_PEERS" . -}}{{- end -}}
{{- if .site.serveTLS -}}
  {{- $_ := set $fixed "TLS_CERT_FILE" "/run/tls/tls.crt" -}}
  {{- $_ := set $fixed "TLS_KEY_FILE" "/run/tls/tls.key" -}}
{{- end -}}
{{- if $v.database.caConfigMap -}}{{- $_ := set $fixed "DATABASE_CA_FILE" "/run/postgres/ca.crt" -}}{{- end -}}
{{- if $v.valkey.caConfigMap -}}{{- $_ := set $fixed "REDIS_CA_FILE" "/run/redis/ca.crt" -}}{{- end -}}
{{- mergeOverwrite $env $fixed | toYaml -}}
{{- end -}}

{{- define "rchat.settings" -}}
{{- $r := .root -}}
{{- $v := $r.Values -}}
{{ printf "\n---" }}
apiVersion: v1
kind: ConfigMap
metadata:
  name: {{ $r.Release.Name }}-config
data: {{ include "rchat.config" . | nindent 2 }}
{{- if $v.webIdentity.roleArn }}
{{ printf "\n---" }}
apiVersion: v1
kind: ServiceAccount
metadata:
  name: {{ $r.Release.Name }}-media
automountServiceAccountToken: false
{{- end }}
{{- with $v.secrets }}
{{ printf "\n---" }}
apiVersion: v1
kind: Secret
metadata:
  name: {{ include "rchat.secret" $r }}
type: Opaque
stringData: {{ . | toYaml | nindent 2 }}
{{- end }}
{{- if and .site.single (not $v.storage.existingClaim) }}
{{ printf "\n---" }}
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: {{ $r.Release.Name }}-data
  annotations:
    helm.sh/resource-policy: keep
spec:
  accessModes: [ReadWriteOnce]
  {{- with $v.storage.className }}
  storageClassName: {{ . | quote }}
  {{- end }}
  resources:
    requests:
      storage: {{ $v.storage.size | quote }}
{{- end }}
{{- end -}}

{{- define "rchat.database" -}}
{{- $r := .root -}}
{{- if eq $r.Values.database.bundled "cnpg" -}}
name: {{ $r.Release.Name }}-pg-app
key: uri
{{- else -}}
name: {{ include "rchat.secret" $r }}
key: DATABASE_URL
{{- end -}}
{{- end -}}

{{- define "rchat.env" -}}
{{- $r := .root -}}
{{- $v := $r.Values -}}
{{- $u := .unit -}}
{{- $pool := $u.pool | default dict -}}
envFrom:
  {{- if .site.hasSecret }}
  - secretRef: { name: {{ include "rchat.secret" $r }} }
  {{- end }}
  - configMapRef: { name: {{ $r.Release.Name }}-config }
env:
  - name: RCHAT_ROLES
    value: {{ $u.role | quote }}
  - name: DATABASE_MAX_CONNECTIONS
    value: {{ ternary 1 $u.size .site.single | int | quote }}
  {{- if eq $u.role "relay" }}
  - name: HOST
    valueFrom:
      fieldRef: { fieldPath: status.hostIP }
  - name: SERVER_PORT
    value: "3270"
  {{- end }}
  {{- with $pool.replicaSecret }}
  - name: DATABASE_REPLICA_URLS
    valueFrom:
      secretKeyRef: { name: {{ . | quote }}, key: DATABASE_REPLICA_URLS }
  {{- end }}
  {{- if $u.identity }}
  {{- $i := $v.webIdentity }}
  - name: S3_ENDPOINT
    value: "https://s3.{{ $i.region }}.amazonaws.com{{ if hasPrefix "cn-" $i.region }}.cn{{ end }}"
  - { name: S3_BUCKET, value: {{ $i.bucket | quote }} }
  - { name: AWS_ROLE_ARN, value: {{ $i.roleArn | quote }} }
  - { name: AWS_REGION, value: {{ $i.region | quote }} }
  - { name: AWS_STS_REGIONAL_ENDPOINTS, value: regional }
  - { name: AWS_WEB_IDENTITY_TOKEN_FILE, value: /run/identity/token }
  {{- end }}
  {{- if .site.single }}
  - name: DATABASE_URL
    value: /data/rchat.db
  {{- else }}
  - name: DATABASE_URL
    valueFrom:
      secretKeyRef: {{ include "rchat.database" . | nindent 8 }}
  {{- if $v.valkey.bundled }}
  - name: VALKEY_PASSWORD
    valueFrom:
      secretKeyRef: { name: {{ include "rchat.secret" $r }}, key: VALKEY_PASSWORD }
  - name: REDIS_URL
    value: "redis://:$(VALKEY_PASSWORD)@{{ $r.Release.Name }}-valkey:6379"
  {{- else }}
  - name: REDIS_URL
    valueFrom:
      secretKeyRef: { name: {{ include "rchat.secret" $r }}, key: REDIS_URL }
  {{- end }}
  {{- end }}
  {{- if and $v.metrics.enabled $v.metrics.tokenSecret }}
  - name: METRICS_TOKEN
    valueFrom:
      secretKeyRef: { name: {{ $v.metrics.tokenSecret | quote }}, key: METRICS_TOKEN }
  {{- end }}
  {{- with $u.tags }}
  - name: RCHAT_TAGS
    value: {{ . | quote }}
  - name: RCHAT_DEDICATED
    value: {{ ($pool.dedicated | default false) | quote }}
  {{- end }}
  {{- range $key, $value := $pool.env }}
  - name: {{ $key }}
    value: {{ $value | toString | replace "$" "$$" | quote }}
  {{- end }}
{{- end -}}

{{- define "rchat.mounts" -}}
- name: tmp
  mountPath: /tmp
- name: cache
  mountPath: /app/.next/cache
{{- if and .unit .unit.identity }}
- name: identity
  mountPath: /run/identity
  readOnly: true
{{- end }}
{{- if .site.single }}
- name: data
  mountPath: /data
{{- end }}
{{- if .site.serveTLS }}
- name: tls
  mountPath: /run/tls
  readOnly: true
{{- end }}
{{- if .root.Values.database.caConfigMap }}
- name: postgres-ca
  mountPath: /run/postgres
  readOnly: true
{{- end }}
{{- if .root.Values.valkey.caConfigMap }}
- name: redis-ca
  mountPath: /run/redis
  readOnly: true
{{- end }}
{{- end -}}

{{- define "rchat.volumes" -}}
{{- $r := .root -}}
- name: tmp
  emptyDir: {}
- name: cache
  emptyDir: {}
{{- if and .unit .unit.identity }}
- name: identity
  projected:
    defaultMode: 288
    sources:
      - serviceAccountToken:
          path: token
          audience: sts.amazonaws.com
          expirationSeconds: 3600
{{- end }}
{{- if .site.single }}
- name: data
  persistentVolumeClaim:
    claimName: {{ default (printf "%s-data" $r.Release.Name) $r.Values.storage.existingClaim }}
{{- end }}
{{- if .site.serveTLS }}
- name: tls
  secret:
    secretName: {{ default (printf "%s-pool-tls" $r.Release.Name) $r.Values.tls.secretName }}
    defaultMode: 288
{{- end }}
{{- with $r.Values.database.caConfigMap }}
- name: postgres-ca
  configMap: { name: {{ . | quote }} }
{{- end }}
{{- with $r.Values.valkey.caConfigMap }}
- name: redis-ca
  configMap: { name: {{ . | quote }} }
{{- end }}
{{- end -}}
