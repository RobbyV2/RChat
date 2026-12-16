{{- define "rchat.jobs" -}}
{{- $r := .root -}}
{{- $v := $r.Values -}}
{{- $name := $r.Release.Name -}}
{{- if and .site.split $v.migrateJob -}}
{{- $pre := and $v.existingSecret (not $v.valkey.bundled) (eq $v.database.bundled "none") -}}
{{- $ctx := dict "root" $r "site" .site "unit" (dict "role" "api" "size" 2) }}
{{ printf "\n---" }}
apiVersion: batch/v1
kind: Job
metadata:
  name: {{ $name }}-migrate-{{ $r.Release.Revision }}
  {{- if $pre }}
  annotations:
    helm.sh/hook: pre-install,pre-upgrade
    helm.sh/hook-delete-policy: before-hook-creation,hook-succeeded
  {{- end }}
spec:
  backoffLimit: 4
  ttlSecondsAfterFinished: 86400
  template:
    metadata:
      labels:
        app.kubernetes.io/instance: {{ $name | quote }}
        rchat.app/process: server
    spec:
      {{- include "rchat.pod" $r | nindent 6 }}
      restartPolicy: Never
      containers:
        - name: migrate
          image: {{ include "rchat.image" $r | quote }}
          imagePullPolicy: {{ $v.image.pullPolicy }}
          securityContext: {{ include "rchat.restricted" . | nindent 12 }}
          command: ["/app/server", "db", "migrate"]
          {{- if $pre }}
          envFrom:
            - secretRef: { name: {{ include "rchat.secret" $r }} }
          env:
            {{- range $key, $value := (include "rchat.config" . | fromYaml) }}
            - name: {{ $key }}
              value: {{ $value | toString | replace "$" "$$" | quote }}
            {{- end }}
            - name: DATABASE_URL
              valueFrom:
                secretKeyRef: {{ include "rchat.database" . | nindent 18 }}
            - name: REDIS_URL
              valueFrom:
                secretKeyRef: { name: {{ include "rchat.secret" $r }}, key: REDIS_URL }
            - { name: RCHAT_ROLES, value: api }
            - { name: DATABASE_MAX_CONNECTIONS, value: "2" }
          {{- else }}
          {{- include "rchat.env" $ctx | nindent 10 }}
          {{- end }}
          volumeMounts: {{ include "rchat.mounts" . | nindent 12 }}
      volumes: {{ include "rchat.volumes" . | nindent 8 }}
{{- end }}
{{- $backup := $v.backup.postgres -}}
{{- if $backup.schedule }}
{{- $source := default (printf "%s-pg-app" $name) $backup.databaseSecret -}}
{{ printf "\n---" }}
apiVersion: batch/v1
kind: CronJob
metadata:
  name: {{ $name }}-backup
spec:
  schedule: {{ $backup.schedule | quote }}
  concurrencyPolicy: Forbid
  startingDeadlineSeconds: 3600
  successfulJobsHistoryLimit: 1
  failedJobsHistoryLimit: 3
  jobTemplate:
    spec:
      backoffLimit: 2
      template:
        spec:
          {{- include "rchat.pod" $r | nindent 10 }}
          restartPolicy: Never
          initContainers:
            - name: dump
              image: {{ $backup.databaseImage | quote }}
              securityContext: {{ include "rchat.restricted" . | nindent 16 }}
              command: ["sh", "-ec"]
              args:
                - |
                  umask 077
                  pg_dump --no-password --no-owner --no-acl --format=custom --file=/backup/site.dump
                  pg_restore --list /backup/site.dump > /dev/null
              env:
                {{- range $var, $key := dict "PGDATABASE" "dbname" "PGUSER" "username" "PGPASSWORD" "password" "PGHOST" "host" "PGPORT" "port" }}
                - name: {{ $var }}
                  valueFrom:
                    secretKeyRef: { name: {{ $source | quote }}, key: {{ $key }} }
                {{- end }}
                - { name: PGCONNECT_TIMEOUT, value: "15" }
                - { name: PGSSLMODE, value: {{ ternary "require" "verify-full" (and (eq $v.database.bundled "cnpg") (not $v.database.caConfigMap)) | quote }} }
                {{- if $v.database.caConfigMap }}
                - { name: PGSSLROOTCERT, value: /run/postgres/ca.crt }
                {{- else if eq $v.database.bundled "none" }}
                - { name: PGSSLROOTCERT, value: system }
                {{- end }}
              volumeMounts:
                - { name: out, mountPath: /backup }
                {{- if $v.database.caConfigMap }}
                - { name: ca, mountPath: /run/postgres, readOnly: true }
                {{- end }}
          containers:
            - name: upload
              image: {{ $backup.uploadImage | quote }}
              securityContext: {{ include "rchat.restricted" . | nindent 16 }}
              command: ["sh", "-ec"]
              args:
                - |
                  file="$(date -u +%Y%m%dT%H%M%SZ)-$HOSTNAME.dump"
                  exec aws s3 cp /backup/site.dump "$DESTINATION/$file" --sse AES256 --only-show-errors
              env:
                - { name: DESTINATION, value: {{ trimSuffix "/" $backup.s3 | quote }} }
                - { name: AWS_EC2_METADATA_DISABLED, value: "true" }
                - { name: HOME, value: /tmp }
                {{- range $key := list "AWS_ACCESS_KEY_ID" "AWS_SECRET_ACCESS_KEY" "AWS_REGION" "AWS_SESSION_TOKEN" }}
                - name: {{ $key }}
                  valueFrom:
                    secretKeyRef: { name: {{ $backup.credentialsSecret | quote }}, key: {{ $key }}, optional: {{ eq $key "AWS_SESSION_TOKEN" }} }
                {{- end }}
              volumeMounts:
                - { name: out, mountPath: /backup, readOnly: true }
                - { name: tmp, mountPath: /tmp }
          volumes:
            - { name: out, emptyDir: {} }
            - { name: tmp, emptyDir: {} }
            {{- if $v.database.caConfigMap }}
            - name: ca
              configMap: { name: {{ $v.database.caConfigMap | quote }} }
            {{- end }}
{{- end }}
{{- end -}}
