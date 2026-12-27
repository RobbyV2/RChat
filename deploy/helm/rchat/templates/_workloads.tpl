{{- define "rchat.workloads" -}}
{{- $r := .root -}}
{{- $v := $r.Values -}}
{{- $site := .site -}}
{{- $scheme := ternary "HTTPS" "HTTP" $site.serveTLS -}}
{{- $config := include "rchat.config" . | sha256sum -}}
{{- range $u := $site.units -}}
{{- $ctx := dict "root" $r "site" $site "unit" $u -}}
{{- $name := printf "%s-%s" $r.Release.Name $u.name -}}
{{- $peer := eq $u.role "peerjs" -}}
{{- $deny := eq $u.role "deny" -}}
{{- $app := not (or $peer $deny) -}}
{{- $relay := eq $u.role "relay" -}}
{{- $sfu := eq $u.role "sfu" -}}
{{- $roll := and (not $site.single) $app (not $relay) (not $sfu) -}}
{{- $tags := include "rchat.selector" (dict "name" $u.name "release" $r.Release.Name) -}}
{{- $pool := default dict $u.pool -}}
{{- $port := ternary 9001 3000 $peer -}}
{{- $target := ternary 3270 $port $relay -}}
{{ printf "\n---" }}
apiVersion: apps/v1
kind: Deployment
metadata:
  name: {{ $name }}
  labels: {{ $tags | nindent 4 }}
spec:
  {{- if not $u.scale }}
  replicas: {{ int $u.replicas }}
  {{- end }}
  revisionHistoryLimit: 3
  strategy:
    {{- if $roll }}
    type: RollingUpdate
    rollingUpdate:
      maxUnavailable: 0
      maxSurge: {{ if eq $u.role "gateway" }}1{{ else }}25%{{ end }}
    {{- else }}
    type: Recreate
    {{- end }}
  selector:
    matchLabels: {{ $tags | nindent 6 }}
  template:
    metadata:
      labels: {{ $tags | nindent 8 }}
        rchat.app/process: {{ ternary "server" "edge" $app }}
        rchat.app/role: {{ $u.role | quote }}
      {{- if $app }}
      annotations:
        checksum/config: {{ $config | quote }}
        checksum/credentials: {{ list $v.secrets $v.secretRevision | toJson | sha256sum | quote }}
      {{- end }}
    spec:
      {{- include "rchat.pod" $r | nindent 6 }}
      {{- if $u.identity }}
      serviceAccountName: {{ $r.Release.Name }}-media
      {{- end }}
      terminationGracePeriodSeconds: {{ add $site.drain 20 }}
      {{- if $relay }}
      hostNetwork: true
      dnsPolicy: ClusterFirstWithHostNet
      nodeSelector: {{ $v.relay.nodeSelector | toYaml | nindent 8 }}
      {{- end }}
      {{- with $pool.affinity }}
      affinity: {{ . | toYaml | nindent 8 }}
      {{- end }}
      {{- if and $sfu $v.sfu.nodeSelector }}
      nodeSelector: {{ $v.sfu.nodeSelector | toYaml | nindent 8 }}
      {{- else if $pool.nodeSelector }}
      nodeSelector: {{ $pool.nodeSelector | toYaml | nindent 8 }}
      {{- end }}
      {{- with $pool.tolerations }}
      tolerations: {{ . | toYaml | nindent 8 }}
      {{- end }}
      {{- with $pool.topologySpreadConstraints }}
      topologySpreadConstraints:
      {{- range . }}
        - {{ mergeOverwrite (deepCopy .) (dict "labelSelector" (dict "matchLabels" ($tags | fromYaml))) | toJson }}
      {{- end }}
      {{- end }}
      containers:
        - name: {{ $u.role }}
          image: {{ include "rchat.image" $r | quote }}
          imagePullPolicy: {{ $v.image.pullPolicy }}
          securityContext: {{ include "rchat.restricted" $r | nindent 12 }}
          ports:
            - { name: http, containerPort: {{ $target }}, protocol: TCP }
            {{- if $sfu }}
            {{- $udp := default 10000 $v.env.SFU_PORT | int }}
            - { name: sfu, containerPort: {{ $udp }}, hostPort: {{ $udp }}, protocol: UDP }
            {{- else if $relay }}
            - { name: stun, containerPort: {{ default 3478 $v.env.RELAY_PORT | int }}, protocol: UDP }
            {{- end }}
          {{- if $app }}
          {{- include "rchat.env" $ctx | nindent 10 }}
          resources: {{ $u.resources | toYaml | nindent 12 }}
          lifecycle:
            preStop:
              exec:
                command: ["sleep", "5"]
          startupProbe:
            httpGet: { path: /api/v1/health, port: http, scheme: {{ $scheme }} }
            periodSeconds: 2
            failureThreshold: 60
          livenessProbe:
            httpGet: { path: /api/v1/health, port: http, scheme: {{ $scheme }} }
            periodSeconds: 10
          readinessProbe:
            httpGet: { path: /api/v1/ready, port: http, scheme: {{ $scheme }} }
            periodSeconds: 5
            timeoutSeconds: 3
          volumeMounts: {{ include "rchat.mounts" $ctx | nindent 12 }}
      volumes: {{ include "rchat.volumes" $ctx | nindent 8 }}
          {{- else }}
          {{- if $deny }}
          command: ["bun", "-e", "Bun.serve({port:3000,fetch:()=>new Response(null,{status:404})})"]
          readinessProbe:
            tcpSocket: { port: http }
          {{- else }}
          command: ["/app/start.sh", "peer"]
          env:
            - name: TRUSTED_PROXIES
              value: {{ $v.trustedProxies | quote }}
            {{- range $key := list "PEERJS_PEERS_PER_IP" "PEERJS_CONCURRENT_LIMIT" }}
            {{- if hasKey $v.env $key }}
            - name: {{ $key }}
              value: {{ get $v.env $key | quote }}
            {{- end }}
            {{- end }}
          readinessProbe:
            httpGet: { path: /peerjs, port: http }
            periodSeconds: 5
          {{- end }}
          resources:
            requests: { cpu: 20m, memory: 64Mi }
          volumeMounts:
            - { name: tmp, mountPath: /tmp }
      volumes:
        - { name: tmp, emptyDir: {} }
          {{- end }}
{{ printf "\n---" }}
apiVersion: v1
kind: Service
metadata:
  name: {{ $name }}
  labels: {{ $tags | nindent 4 }}
    rchat.app/process: {{ ternary "server" "edge" $app }}
  {{- if and $site.remote (eq $u.role "gateway") }}
  {{- include "rchat.internalLB" $r | nindent 2 }}
  {{- end }}
spec:
  {{- if and $site.remote (eq $u.role "gateway") }}
  type: {{ $v.service.type }}
  {{- if eq $v.service.type "LoadBalancer" }}
  loadBalancerSourceRanges: {{ $v.allowFrom | toJson }}
  {{- end }}
  {{- end }}
  selector: {{ $tags | nindent 4 }}
  ports:
    - { name: http, port: {{ $port }}, targetPort: http, protocol: TCP }
{{- if $roll }}
{{ printf "\n---" }}
apiVersion: policy/v1
kind: PodDisruptionBudget
metadata:
  name: {{ $name }}
spec:
  maxUnavailable: 1
  selector:
    matchLabels: {{ $tags | nindent 6 }}
{{- if $u.scale }}
{{ include "rchat.autoscale" $ctx }}
{{- end }}
{{- end }}
{{- end }}
{{- end -}}

{{- define "rchat.internalLB" -}}
{{- $svc := .Values.service -}}
{{- $a := deepCopy $svc.annotations -}}
{{- if eq $svc.type "LoadBalancer" -}}
  {{- if eq $svc.platform "eks" -}}
    {{- $_ := set $a "service.beta.kubernetes.io/aws-load-balancer-scheme" "internal" -}}
  {{- else if eq $svc.platform "aks" -}}
    {{- $_ := set $a "service.beta.kubernetes.io/azure-load-balancer-internal" "true" -}}
  {{- else if eq $svc.platform "gke" -}}
    {{- $_ := set $a "networking.gke.io/load-balancer-type" "Internal" -}}
  {{- else if eq $svc.platform "hetzner" -}}
    {{- $_ := set $a "load-balancer.hetzner.cloud/disable-public-network" "true" -}}
    {{- $_ := set $a "load-balancer.hetzner.cloud/use-private-ip" "true" -}}
  {{- else if not $a -}}
    {{- fail "Set the internal load balancer annotations for this platform" -}}
  {{- end -}}
{{- end -}}
{{- if $a }}
annotations: {{ $a | toYaml | nindent 2 }}
{{- end -}}
{{- end -}}

{{- define "rchat.scaleDown" -}}
scaleDown:
  stabilizationWindowSeconds: 300
  policies:
    - { type: Pods, value: 1, periodSeconds: 60 }
{{- end -}}

{{- define "rchat.autoscale" -}}
{{- $r := .root -}}
{{- $name := printf "%s-%s" $r.Release.Name .unit.name -}}
{{- $scale := .unit.scale -}}
{{- $sockets := gt (int $scale.socketsPerCopy) 0 -}}
{{- if and $sockets $r.Values.metrics.prometheusAddress ($r.Capabilities.APIVersions.Has "keda.sh/v1alpha1/ScaledObject") }}
{{ printf "\n---" }}
apiVersion: keda.sh/v1alpha1
kind: ScaledObject
metadata:
  name: {{ $name }}
spec:
  scaleTargetRef: { name: {{ $name }} }
  minReplicaCount: {{ int $scale.min }}
  maxReplicaCount: {{ int $scale.max }}
  advanced:
    horizontalPodAutoscalerConfig:
      behavior: {{ include "rchat.scaleDown" . | nindent 8 }}
  triggers:
    - type: prometheus
      metricType: AverageValue
      metadata:
        serverAddress: {{ $r.Values.metrics.prometheusAddress | quote }}
        query: 'sum(rchat_ws_sockets{namespace="{{ $r.Release.Namespace }}",service="{{ $name }}"})'
        threshold: {{ $scale.socketsPerCopy | int | quote }}
        ignoreNullValues: "false"
{{- else }}
{{ printf "\n---" }}
apiVersion: autoscaling/v2
kind: HorizontalPodAutoscaler
metadata:
  name: {{ $name }}
spec:
  scaleTargetRef:
    apiVersion: apps/v1
    kind: Deployment
    name: {{ $name }}
  minReplicas: {{ int $scale.min }}
  maxReplicas: {{ int $scale.max }}
  {{- if eq .unit.role "gateway" }}
  behavior: {{ include "rchat.scaleDown" . | nindent 4 }}
  {{- end }}
  metrics:
    {{- if $sockets }}
    - type: Pods
      pods:
        metric: { name: rchat_ws_sockets }
        target:
          type: AverageValue
          averageValue: {{ $scale.socketsPerCopy | int | quote }}
    {{- else }}
    - type: Resource
      resource:
        name: cpu
        target:
          type: Utilization
          averageUtilization: {{ int (default 70 $scale.cpu) }}
    {{- end }}
{{- end }}
{{- end -}}
