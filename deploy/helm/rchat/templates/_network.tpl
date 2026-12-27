{{- define "rchat.network" -}}
{{- $r := .root -}}
{{- $name := $r.Release.Name -}}
{{- $v := $r.Values -}}
{{- $net := $v.networkPolicy -}}
{{ printf "\n---" }}
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: {{ $name }}-ingress
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: rchat
      app.kubernetes.io/instance: {{ $name | quote }}
    matchExpressions:
      - { key: rchat.app/process, operator: In, values: [server, edge] }
  policyTypes: [Ingress]
  ingress:
    - from:
        {{- if .site.remote }}
        {{- range $cidr := $v.allowFrom }}
        - ipBlock: { cidr: {{ $cidr | quote }} }
        {{- end }}
        {{- else }}
        - namespaceSelector:
            matchLabels: { kubernetes.io/metadata.name: {{ $net.routerNamespace | quote }} }
          {{- with $net.routerLabels }}
          podSelector:
            matchLabels: {{ . | toYaml | nindent 14 }}
          {{- end }}
        {{- end }}
        - podSelector:
            matchLabels: { rchat.app/readiness-test: {{ $name | quote }} }
      ports:
        - { protocol: TCP, port: 3000 }
        {{- if .site.split }}
        - { protocol: TCP, port: 9001 }
        {{- end }}
    {{- if $v.metrics.serviceMonitor }}
    - from:
        - namespaceSelector:
            matchLabels: { kubernetes.io/metadata.name: {{ $v.metrics.scrapeNamespace | quote }} }
      ports:
        - { protocol: TCP, port: 3000 }
    {{- end }}
{{- if .site.hasSfu }}
{{ printf "\n---" }}
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: {{ $name }}-sfu
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/instance: {{ $name | quote }}
      rchat.app/role: sfu
  policyTypes: [Ingress]
  ingress:
    - ports:
        - { protocol: UDP, port: {{ default 10000 $v.env.SFU_PORT | int }} }
{{- end }}
{{- if and (not .site.single) (eq $net.egress "restricted") }}
{{ printf "\n---" }}
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: {{ $name }}-egress
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/instance: {{ $name | quote }}
      rchat.app/process: server
    matchExpressions:
      - { key: rchat.app/role, operator: In, values: [gateway, web, search, media] }
  policyTypes: [Egress]
  egress:
    - to:
        - namespaceSelector:
            matchLabels: { kubernetes.io/metadata.name: kube-system }
      ports:
        - { protocol: UDP, port: 53 }
        - { protocol: TCP, port: 53 }
    {{- if $v.valkey.bundled }}
    - to:
        - podSelector:
            matchLabels:
              app.kubernetes.io/instance: {{ $name | quote }}
              app.kubernetes.io/component: valkey
      ports:
        - { protocol: TCP, port: 6379 }
    {{- end }}
    {{- if eq $v.database.bundled "cnpg" }}
    - to:
        - podSelector:
            matchLabels: { cnpg.io/cluster: {{ $name }}-pg }
      ports:
        - { protocol: TCP, port: 5432 }
    {{- end }}
    {{- with $net.egressTo }}
    - to:
        {{- range . }}
        - ipBlock: { cidr: {{ . | quote }} }
        {{- end }}
    {{- end }}
    {{- with $net.stsCidrs }}
    - to:
        {{- range . }}
        - ipBlock: { cidr: {{ . | quote }} }
        {{- end }}
      ports:
        - { protocol: TCP, port: 443 }
    {{- end }}
{{- end }}
{{- if $v.metrics.serviceMonitor }}
{{ printf "\n---" }}
apiVersion: monitoring.coreos.com/v1
kind: ServiceMonitor
metadata:
  name: {{ $name }}
spec:
  selector:
    matchLabels:
      app.kubernetes.io/instance: {{ $name | quote }}
      rchat.app/process: server
  endpoints:
    - port: http
      path: /_rchat/metrics
      interval: 30s
      scheme: {{ ternary "https" "http" .site.serveTLS }}
      {{- if .site.serveTLS }}
      tlsConfig:
        serverName: {{ $v.tls.hostname | quote }}
        {{- with $v.tls.caConfigMap }}
        ca:
          configMap: { name: {{ . | quote }}, key: ca.crt }
        {{- end }}
      {{- end }}
      {{- with $v.metrics.tokenSecret }}
      authorization:
        type: Bearer
        credentials: { name: {{ . | quote }}, key: METRICS_TOKEN }
      {{- end }}
{{- end }}
{{- end -}}
