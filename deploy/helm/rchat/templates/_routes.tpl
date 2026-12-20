{{- define "rchat.routes" -}}
{{- $r := .root -}}
{{- $v := $r.Values -}}
{{- $name := $r.Release.Name -}}
{{- $site := .site -}}
{{- if and $site.serveTLS $v.tls.certManagerIssuer }}
{{ printf "\n---" }}
apiVersion: cert-manager.io/v1
kind: Certificate
metadata:
  name: {{ $name }}-pool-tls
spec:
  secretName: {{ default (printf "%s-pool-tls" $name) $v.tls.secretName }}
  dnsNames: [{{ $v.tls.hostname | quote }}]
  issuerRef: { kind: ClusterIssuer, name: {{ $v.tls.certManagerIssuer | quote }} }
{{- end }}
{{- if ne $site.router "none" }}
{{- $tls := $v.router.tls -}}
{{- $certs := dict -}}
{{- range $host := $v.hostnames -}}
  {{- $secret := $tls.secretName -}}
  {{- if $tls.certManagerIssuer -}}
    {{- $secret = printf "%s-tls-%s" $name (sha256sum $host | trunc 12) }}
{{ printf "\n---" }}
apiVersion: cert-manager.io/v1
kind: Certificate
metadata:
  name: {{ $secret }}
spec:
  secretName: {{ $secret }}
  dnsNames: [{{ $host | quote }}]
  issuerRef: { kind: ClusterIssuer, name: {{ $tls.certManagerIssuer | quote }} }
  {{- end -}}
  {{- if $secret -}}{{- $_ := set $certs $host $secret -}}{{- end -}}
{{- end -}}
{{- $gateway := $v.router.gateway -}}
{{- $parents := $gateway.parentRefs -}}
{{- if and (eq $site.router "gateway") $gateway.create -}}
{{- $parents = list (dict "name" $name) }}
{{ printf "\n---" }}
apiVersion: gateway.networking.k8s.io/v1
kind: Gateway
metadata:
  name: {{ $name }}
spec:
  gatewayClassName: {{ $gateway.className | quote }}
  listeners:
    {{- range $index, $host := $v.hostnames }}
    - name: site-{{ $index }}
      hostname: {{ $host | quote }}
      {{- if hasKey $certs $host }}
      port: 443
      protocol: HTTPS
      tls:
        mode: Terminate
        certificateRefs:
          - { kind: Secret, name: {{ get $certs $host | quote }} }
      {{- else }}
      port: 80
      protocol: HTTP
      {{- end }}
    {{- end }}
{{- end }}
{{- $routes := list -}}
{{- range $row := ($r.Files.Get "routes.json" | fromJsonArray) -}}
  {{- $backend := ternary "all" $row.role (and $site.single (ne $row.role "deny")) -}}
  {{- if and (eq $backend "relay") (not (hasKey (default dict $v.roles) "relay")) -}}
    {{- $backend = "deny" -}}
  {{- end -}}
  {{- $routes = append $routes (dict "path" $row.path "match" $row.match "name" $backend "socket" (default false $row.socket)) -}}
  {{- if $row.group -}}
    {{- range $key, $dest := $site.groups -}}
      {{- $routes = append $routes (dict "path" (printf "%s/%s" $row.path $key) "match" "Exact" "name" $dest "socket" true) -}}
    {{- end -}}
  {{- end -}}
{{- end -}}
{{- if not $routes -}}{{ fail "The chart has no route table" }}{{- end -}}
{{- $external := dict -}}
{{- range $pool, $spec := $v.externalPools -}}
  {{- $service := printf "remote-%s-ws" $pool -}}
  {{- $_ := set $external $service $spec -}}
  {{ include "rchat.external" (dict "name" (printf "%s-%s" $name $service) "pool" $spec "router" $site.router) }}
{{- end -}}
{{- $sets := dict -}}
{{- range $row := $routes -}}
  {{- $pool := default dict (get $external $row.name) -}}
  {{- $port := default (ternary 9001 3000 (eq $row.name "peerjs")) $pool.port -}}
  {{- $service := printf "%s-%s" $name $row.name -}}
  {{- if eq $site.router "ingress" -}}
    {{- $key := ternary $row.name "routes" (not (empty $pool)) -}}
    {{- $paths := get $sets $key | default list -}}
    {{- $backend := dict "service" (dict "name" $service "port" (dict "number" (int $port))) -}}
    {{- $_ := set $sets $key (append $paths (dict "path" $row.path "pathType" $row.match "backend" $backend)) -}}
  {{- else -}}
    {{- $key := printf "%s-%s" $row.name (ternary "socket" "http" $row.socket) -}}
    {{- $set := get $sets $key | default (dict "matches" list "socket" $row.socket "name" $service "port" $port) -}}
    {{- $match := dict "type" (ternary "Exact" "PathPrefix" (eq $row.match "Exact")) "value" $row.path -}}
    {{- $_ := set $set "matches" (append $set.matches (dict "path" $match)) -}}
    {{- $_ := set $sets $key $set -}}
  {{- end -}}
{{- end -}}
{{- range $key, $set := $sets -}}
{{- if eq $site.router "ingress" -}}
{{- $ingress := $v.router.ingress -}}
{{- $pool := get $external $key | default dict -}}
{{- $annotations := mergeOverwrite (deepCopy $ingress.annotations) (default dict $pool.annotations) }}
{{ printf "\n---" }}
apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: {{ $name }}-{{ $key }}
  {{- with $annotations }}
  annotations: {{ . | toYaml | nindent 4 }}
  {{- end }}
spec:
  {{- with $ingress.className }}
  ingressClassName: {{ . | quote }}
  {{- end }}
  {{- if $certs }}
  tls:
    {{- range $host, $secret := $certs }}
    - hosts: [{{ $host | quote }}]
      secretName: {{ $secret }}
    {{- end }}
  {{- end }}
  rules:
    {{- range $host := $v.hostnames }}
    - host: {{ $host | quote }}
      http:
        paths: {{ $set | toYaml | nindent 10 }}
    {{- end }}
{{- else -}}
{{- $annotations := deepCopy $gateway.annotations -}}
{{- if and $set.socket $gateway.socketTimeoutAnnotation -}}
  {{- $_ := set $annotations $gateway.socketTimeoutAnnotation "3600" -}}
{{- end }}
{{ printf "\n---" }}
apiVersion: gateway.networking.k8s.io/v1
kind: HTTPRoute
metadata:
  name: {{ $name }}-{{ $key }}
  {{- with $annotations }}
  annotations: {{ . | toYaml | nindent 4 }}
  {{- end }}
spec:
  parentRefs: {{ $parents | toYaml | nindent 4 }}
  hostnames: {{ $v.hostnames | toJson }}
  rules:
    {{- range $chunk := chunk 8 $set.matches }}
    - matches: {{ $chunk | toYaml | nindent 8 }}
      {{- if and $set.socket (not $gateway.socketTimeoutAnnotation) }}
      timeouts: { request: 0s }
      {{- end }}
      backendRefs:
        - { name: {{ $set.name }}, port: {{ int $set.port }} }
    {{- end }}
{{- end }}
{{- end }}
{{- end }}
{{- end -}}

{{- define "rchat.external" -}}
{{- $name := .name -}}
{{- $p := .pool -}}
{{- $port := int (default 3000 $p.port) -}}
{{- $external := eq (default "endpoints" $p.backend) "externalName" }}
{{ printf "\n---" }}
apiVersion: v1
kind: Service
metadata:
  name: {{ $name }}
spec:
  {{- if $external }}
  type: ExternalName
  externalName: {{ $p.host | quote }}
  {{- end }}
  ports:
    - { name: websocket, port: {{ $port }}, protocol: TCP, targetPort: {{ $port }} }
{{- if not $external }}
{{- range $family := list "IPv4" "IPv6" -}}
{{- $addresses := list -}}
{{- range $ip := $p.addresses -}}
  {{- if eq (contains ":" $ip) (eq $family "IPv6") -}}
    {{- $addresses = append $addresses $ip -}}
  {{- end -}}
{{- end -}}
{{- if $addresses }}
{{ printf "\n---" }}
apiVersion: discovery.k8s.io/v1
kind: EndpointSlice
metadata:
  name: {{ $name }}-{{ $family | lower }}
  labels:
    kubernetes.io/service-name: {{ $name }}
    endpointslice.kubernetes.io/managed-by: rchat-chart
addressType: {{ $family }}
ports:
  - { name: websocket, port: {{ $port }}, protocol: TCP }
endpoints:
  {{- range $ip := $addresses }}
  - addresses: [{{ $ip | quote }}]
    conditions: { ready: true }
  {{- end }}
{{- end }}
{{- end }}
{{- end }}
{{- if and (eq .router "gateway") (or (not (hasKey $p "tls")) $p.tls) }}
{{ printf "\n---" }}
apiVersion: gateway.networking.k8s.io/v1
kind: BackendTLSPolicy
metadata:
  name: {{ $name }}
spec:
  targetRefs:
    - { group: "", kind: Service, name: {{ $name }} }
  validation:
    hostname: {{ $p.tlsHostname | quote }}
    {{- with $p.caConfigMap }}
    caCertificateRefs:
      - { group: "", kind: ConfigMap, name: {{ . | quote }} }
    {{- else }}
    wellKnownCACertificates: System
    {{- end }}
{{- end }}
{{- end -}}
