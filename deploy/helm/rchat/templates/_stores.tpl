{{- define "rchat.stores" -}}
{{- $r := .root -}}
{{- $v := $r.Values -}}
{{- $name := $r.Release.Name -}}
{{- if eq $v.database.bundled "cnpg" }}
{{ printf "\n---" }}
apiVersion: postgresql.cnpg.io/v1
kind: Cluster
metadata:
  name: {{ $name }}-pg
  annotations:
    helm.sh/resource-policy: keep
spec:
  instances: {{ int $v.database.instances }}
  imageName: ghcr.io/cloudnative-pg/postgresql:16
  bootstrap:
    initdb:
      database: rchat
      owner: rchat
  storage:
    size: {{ $v.database.storage | quote }}
  postgresql:
    parameters:
      max_connections: {{ $v.database.maxConnections | int | quote }}
{{- end }}
{{- if $v.valkey.bundled }}
{{- $labels := include "rchat.selector" (dict "name" "valkey" "release" $name) }}
{{ printf "\n---" }}
apiVersion: v1
kind: Service
metadata:
  name: {{ $name }}-valkey
spec:
  clusterIP: None
  selector: {{ $labels | nindent 4 }}
  ports:
    - { name: redis, port: 6379 }
{{ printf "\n---" }}
apiVersion: apps/v1
kind: StatefulSet
metadata:
  name: {{ $name }}-valkey
spec:
  serviceName: {{ $name }}-valkey
  replicas: 1
  selector:
    matchLabels: {{ $labels | nindent 6 }}
  template:
    metadata:
      labels: {{ $labels | nindent 8 }}
      annotations:
        checksum/credentials: {{ list $v.secrets.VALKEY_PASSWORD $v.secretRevision | toJson | sha256sum | quote }}
    spec:
      {{- include "rchat.pod" $r | nindent 6 }}
      containers:
        - name: valkey
          image: {{ $v.valkey.image | quote }}
          securityContext: {{ include "rchat.restricted" . | nindent 12 }}
          ports:
            - { name: redis, containerPort: 6379 }
          env:
            - name: REDISCLI_AUTH
              valueFrom:
                secretKeyRef: { name: {{ include "rchat.secret" $r }}, key: VALKEY_PASSWORD }
          command: ["sh", "-ec"]
          args:
            - |
              case "$REDISCLI_AUTH" in
                ''|*[!a-zA-Z0-9_-]*) echo 'Use a URL-safe Valkey password' >&2; exit 1 ;;
              esac
              umask 077
              printf 'requirepass %s\n' "$REDISCLI_AUTH" > /tmp/valkey.conf
              exec valkey-server /tmp/valkey.conf --dir /data --appendonly yes
          readinessProbe:
            exec: { command: ["sh", "-ec", "valkey-cli ping | grep -qx PONG"] }
            periodSeconds: 5
          volumeMounts:
            - { name: tmp, mountPath: /tmp }
            - { name: data, mountPath: /data }
      volumes:
        - { name: tmp, emptyDir: {} }
  volumeClaimTemplates:
    - metadata: { name: data }
      spec:
        accessModes: [ReadWriteOnce]
        resources:
          requests:
            storage: {{ $v.valkey.storage | quote }}
{{ printf "\n---" }}
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: {{ $name }}-valkey
spec:
  podSelector:
    matchLabels: {{ $labels | nindent 6 }}
  policyTypes: [Ingress]
  ingress:
    - from:
        - podSelector:
            matchLabels:
              app.kubernetes.io/instance: {{ $name | quote }}
              rchat.app/process: server
        {{- if hasKey $v.roles "relay" }}
        - ipBlock: { cidr: {{ $v.relay.nodeCidr | quote }} }
        {{- end }}
      ports:
        - { protocol: TCP, port: 6379 }
{{- end }}
{{- end -}}
