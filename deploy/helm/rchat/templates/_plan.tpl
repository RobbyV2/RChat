{{/* Workloads, services, autoscalers and the connection budget all consume this list. */}}
{{- define "rchat.plan" -}}
{{- $v := .Values -}}
{{- $single := eq $v.mode "single" -}}
{{- $remote := eq $v.mode "pool" -}}
{{- $split := eq $v.mode "split" -}}
{{- $drain := ternary 40 20 $remote -}}
{{- if hasKey $v.drain "seconds" -}}{{- $drain = int $v.drain.seconds -}}{{- end -}}
{{- $router := include "rchat.router" . -}}
{{- $serveTLS := and $remote $v.tls.enabled (eq $v.tls.terminate "copies") -}}
{{- $stores := or $v.valkey.bundled (eq $v.database.bundled "cnpg") -}}
{{- $hasSecret := or $v.existingSecret (not (empty $v.secrets)) -}}
{{- if or (gt (len .Release.Name) 30) (not (regexMatch "^[a-z][a-z0-9-]*$" .Release.Name)) -}}
  {{- fail "Use a release name of up to 30 letters, digits and dashes beginning with a letter." -}}
{{- end -}}
{{- $publicHost := first (splitList ":" (regexReplaceAll "^https?://" $v.publicUrl "")) -}}
{{- if not (has $publicHost $v.hostnames) -}}
  {{- fail "hostnames must include the host of publicUrl" -}}
{{- end -}}
{{- if and $v.existingSecret $v.secrets -}}{{ fail "Use either existingSecret or secrets" }}{{- end -}}
{{- if and (not $single) (eq $v.networkPolicy.egress "restricted") (or (not $v.valkey.bundled) (eq $v.database.bundled "none")) (not $v.networkPolicy.egressTo) -}}
  {{- fail "List the external database and Redis networks in networkPolicy.egressTo" -}}
{{- end -}}
{{- if and $v.valkey.bundled $v.valkey.caConfigMap -}}{{ fail "The bundled Valkey uses the cluster network. Set caConfigMap only with an external Valkey." }}{{- end -}}
{{- if and $v.valkey.bundled $v.secrets.VALKEY_PASSWORD (not (regexMatch "^[a-zA-Z0-9_-]+$" $v.secrets.VALKEY_PASSWORD)) -}}
  {{- fail "Use a URL-safe VALKEY_PASSWORD" -}}
{{- end -}}
{{- include "rchat.nonsecret" $v.env -}}
{{- $identity := $v.webIdentity -}}
{{- if or $identity.roleArn $identity.region $identity.bucket -}}
  {{- if not (and $identity.roleArn $identity.region $identity.bucket) -}}
    {{- fail "Set webIdentity.roleArn, webIdentity.region and webIdentity.bucket together" -}}
  {{- end -}}
  {{- include "rchat.noStoreOverride" $v.env -}}
  {{- include "rchat.noStoreOverride" $v.secrets -}}
  {{- if and (not $single) (eq $v.networkPolicy.egress "restricted") (not (and $v.networkPolicy.stsCidrs $v.networkPolicy.egressTo)) -}}
    {{- fail "List the STS endpoint in networkPolicy.stsCidrs and S3 in networkPolicy.egressTo" -}}
  {{- end -}}
{{- end -}}
{{- if and (not $split) (or $v.pools $v.externalPools $stores) -}}
  {{- fail "Only split mode supports additional pools or bundled stores" -}}
{{- end -}}
{{- if $single -}}
  {{- if $v.roles -}}{{ fail "Single mode uses one copy with all roles" }}{{- end -}}
  {{- if and (gt (int $v.backup.sqlite.hours) 0) (not (or $v.env.BACKUP_RECIPIENTS $hasSecret)) -}}
    {{- fail "Set env.BACKUP_RECIPIENTS before enabling SQLite backups" -}}
  {{- end -}}
{{- else -}}
  {{- if gt (int $v.backup.sqlite.hours) 0 -}}{{ fail "SQLite backups require single mode" }}{{- end -}}
  {{- $required := list -}}
  {{- if eq $v.database.bundled "none" -}}{{- $required = append $required "DATABASE_URL" -}}{{- end -}}
  {{- $required = append $required (ternary "VALKEY_PASSWORD" "REDIS_URL" $v.valkey.bundled) -}}
  {{- range $key := $required -}}
    {{- if not (or $v.existingSecret (get $v.secrets $key)) -}}
      {{- fail (printf "Set %s in existingSecret or secrets for %s mode" $key $v.mode) -}}
    {{- end -}}
  {{- end -}}
  {{- if and (hasKey $v.secrets "DATABASE_URL") (not (regexMatch "^postgres(ql)?://" $v.secrets.DATABASE_URL)) -}}
    {{- fail "Use a Postgres DATABASE_URL for a shared site" -}}
  {{- end -}}
  {{- if and (hasKey $v.secrets "REDIS_URL") (not (regexMatch "^rediss?://" $v.secrets.REDIS_URL)) -}}
    {{- fail "Set REDIS_URL to a Redis or Valkey address" -}}
  {{- end -}}
{{- end -}}
{{- with $v.backup.postgres -}}
  {{- if and .schedule (not (and $split .s3 .credentialsSecret)) -}}
    {{- fail "A Postgres backup schedule needs split mode, an S3 destination and credentialsSecret" -}}
  {{- end -}}
  {{- if and .schedule (eq $v.database.bundled "none") (not .databaseSecret) -}}
    {{- fail "Set backup.postgres.databaseSecret to the dump user's connection Secret" -}}
  {{- end -}}
  {{- if and .schedule (or (eq .credentialsSecret .databaseSecret) (eq .credentialsSecret (include "rchat.secret" $))) -}}
    {{- fail "Store the backup uploader credentials in a separate Secret" -}}
  {{- end -}}
{{- end -}}
{{- if and $v.metrics.serviceMonitor (not (and $v.metrics.enabled (or $v.metrics.peers $v.metrics.tokenSecret))) -}}
  {{- fail "ServiceMonitor needs metrics.enabled and metrics.peers or metrics.tokenSecret" -}}
{{- end -}}
{{- if regexMatch "/0+([ ,]|$)" $v.metrics.peers -}}{{ fail "metrics.peers cannot allow every address" }}{{- end -}}
{{- if and $v.router.gateway.create (eq $router "gateway") -}}
  {{- if or (not $v.router.gateway.className) $v.router.gateway.parentRefs -}}
    {{- fail "Set gateway.className and leave parentRefs empty for a chart-owned Gateway" -}}
  {{- end -}}
{{- end -}}
{{- if and $v.router.tls.certManagerIssuer $v.router.tls.secretName -}}
  {{- fail "Use either a router certificate issuer or a TLS Secret" -}}
{{- end -}}
{{- if and (eq $router "gateway") (not $v.router.gateway.create) (or $v.router.tls.certManagerIssuer $v.router.tls.secretName) -}}
  {{- fail "Configure TLS on the shared Gateway's listeners" -}}
{{- end -}}
{{- if and (ne $router "none") (or (ne $router "gateway") $v.router.gateway.create) (hasPrefix "https://" $v.publicUrl) (not (or $v.router.tls.certManagerIssuer $v.router.tls.secretName)) -}}
  {{- fail "An HTTPS site needs router.tls.secretName or router.tls.certManagerIssuer" -}}
{{- end -}}
{{- if $remote -}}
  {{- if gt (len $v.tags) 15 -}}{{ fail "A remote pool adds its cluster tag. Supply at most 15 other tags." }}{{- end -}}
  {{- if hasKey $v.tags "cluster" -}}{{ fail "The cluster tag comes from pool" }}{{- end -}}
  {{- if not (and $v.pool (gt (int $v.connections) 0) $v.allowFrom) -}}
    {{- fail "A pool release needs pool, connections and allowFrom" -}}
  {{- end -}}
  {{- if ne $router "none" -}}{{ fail "Pool releases have no public routes. Set router.kind to none." }}{{- end -}}
  {{- if or (ne $v.networkPolicy.egress "restricted") (not $v.networkPolicy.egressTo) -}}
    {{- fail "Set restricted egress and networkPolicy.egressTo for the remote stores" -}}
  {{- end -}}
  {{- if and $serveTLS (not (or $v.tls.secretName $v.tls.certManagerIssuer)) -}}
    {{- fail "Pool TLS needs tls.secretName or tls.certManagerIssuer" -}}
  {{- end -}}
  {{- if and $serveTLS (or $v.tls.certManagerIssuer $v.metrics.serviceMonitor) (not $v.tls.hostname) -}}
    {{- fail "Set tls.hostname to the name on the pool certificate" -}}
  {{- end -}}
  {{- if and $v.tls.enabled (eq $v.tls.terminate "loadBalancer") -}}
    {{- $a := $v.service.annotations -}}
    {{- if ne $v.service.type "LoadBalancer" -}}{{ fail "TLS termination requires a LoadBalancer Service" }}{{- end -}}
    {{- if eq $v.service.platform "eks" -}}
      {{- if not (get $a "service.beta.kubernetes.io/aws-load-balancer-ssl-cert") -}}{{ fail "Set the AWS load balancer certificate annotation" }}{{- end -}}
    {{- else if eq $v.service.platform "hetzner" -}}
      {{- if or (ne (get $a "load-balancer.hetzner.cloud/protocol") "https") (not (get $a "load-balancer.hetzner.cloud/http-certificates")) -}}
        {{- fail "Set Hetzner protocol to https and supply http-certificates" -}}
      {{- end -}}
    {{- else -}}{{ fail "This load balancer passes TCP through. Set tls.terminate to copies." }}{{- end -}}
  {{- end -}}
  {{- if and (eq $v.service.type "LoadBalancer") (not $v.service.internal) -}}{{ fail "Use an internal load balancer for a remote pool" }}{{- end -}}
{{- end -}}
{{- if and $v.externalPools $stores -}}{{ fail "externalPools require external Postgres and Redis with TLS" }}{{- end -}}
{{- $defaults := include "rchat.defaults" . | fromYaml -}}
{{- $main := dict "roles" (default $defaults $v.roles) -}}
{{- if $single -}}
  {{- $main = dict "roles" (dict "all" (dict "replicas" 1)) -}}
{{- else if $remote -}}
  {{- $main = dict "roles" $v.roles "tags" (merge (dict "cluster" $v.pool) $v.tags) "dedicated" $v.dedicated "groups" $v.groups -}}
  {{- if not (hasKey $v.roles "gateway") -}}{{ fail "A pool release needs a gateway role" }}{{- end -}}
{{- else -}}
  {{- if hasKey $v.roles "relay" -}}
    {{- if not (and $v.relay.nodeSelector $v.env.RELAY_PUBLIC_IP) -}}
      {{- fail "Pin the relay with relay.nodeSelector and set env.RELAY_PUBLIC_IP" -}}
    {{- end -}}
    {{- if and $v.valkey.bundled (not $v.relay.nodeCidr) -}}
      {{- fail "Set relay.nodeCidr to the relay node's internal address for the bundled Valkey" -}}
    {{- end -}}
  {{- end -}}
  {{- range $role, $_ := $defaults -}}
    {{- if not (hasKey $main.roles $role) -}}{{ fail (printf "Split mode needs the %s role" $role) }}{{- end -}}
  {{- end -}}
{{- end -}}
{{- $groups := dict -}}
{{- $tags := dict -}}
{{- $units := list -}}
{{- $total := 0 -}}
{{- $hasSfu := false -}}
{{- $pools := deepCopy $v.pools -}}
{{- $_ := set $pools "" $main -}}
{{- range $name, $pool := $pools -}}
  {{- if not $pool.roles -}}{{ fail (printf "Set roles for pool %s" $name) }}{{- end -}}
  {{- $labels := include "rchat.tags" ($pool.tags | default dict) -}}
  {{- if hasKey $tags $labels -}}{{ fail (printf "Repeated placement tags for pool %s" $name) }}{{- end -}}
  {{- $_ := set $tags $labels true -}}
  {{- include "rchat.nonsecret" ($pool.env | default dict) -}}
  {{- if $identity.roleArn -}}{{- include "rchat.noStoreOverride" ($pool.env | default dict) -}}{{- end -}}
  {{- if and $pool.groups (not (hasKey $pool.roles "gateway")) -}}{{ fail (printf "Pool %s needs a gateway to serve groups" $name) }}{{- end -}}
  {{- $prefix := ternary (printf "%s-" $name) "" (ne $name "") -}}
  {{- range $key := $pool.groups -}}
    {{- if hasKey $groups $key -}}{{ fail (printf "Group %s has two gateway pools" $key) }}{{- end -}}
    {{- $_ := set $groups $key (printf "%sgateway" $prefix) -}}
  {{- end -}}
  {{- range $role, $cfg := $pool.roles -}}
    {{- if and (or $name $remote) (not (has $role (list "gateway" "jobs" "embeds" "sfu"))) -}}
      {{- fail (printf "A placement pool cannot serve %s" $role) -}}
    {{- end -}}
    {{- $scale := $cfg.autoscale | default dict -}}
    {{- $replicas := int (default 1 $cfg.replicas) -}}
    {{- if and (has $role (list "relay" "sfu")) (or $scale (ne $replicas 1)) -}}
      {{- fail (printf "Run exactly one %s copy without autoscaling" $role) -}}
    {{- end -}}
    {{- if eq $role "sfu" -}}
      {{- if $hasSfu -}}{{ fail "Run the sfu role in only one pool" }}{{- end -}}
      {{- if not (and (or $v.sfu.nodeSelector $pool.nodeSelector) (or $v.env.SFU_PUBLIC_IP $v.env.RELAY_PUBLIC_IP)) -}}
        {{- fail "Pin the sfu role with sfu.nodeSelector or its pool selector and set env.SFU_PUBLIC_IP" -}}
      {{- end -}}
      {{- $hasSfu = true -}}
    {{- end -}}
    {{- $max := int (default $replicas $scale.max) -}}
    {{- if and $scale (or (gt (int $scale.min) $max) (gt $replicas $max)) -}}{{ fail (printf "Invalid replica range for %s%s" $prefix $role) }}{{- end -}}
    {{- $sockets := gt (int $scale.socketsPerCopy) 0 -}}
    {{- if and $sockets (or (ne $role "gateway") (not $v.metrics.enabled)) -}}{{ fail "socketsPerCopy requires a gateway with metrics.enabled" }}{{- end -}}
    {{- $surge := ternary 1 (div (add $max 3) 4) (eq $role "gateway") -}}
    {{- if has $role (list "relay" "sfu") -}}{{- $surge = 0 -}}{{- end -}}
    {{- $size := int (ternary 1 $v.database.poolPerCopy (eq $role "web")) -}}
    {{- if not $single -}}{{- $total = add $total (mul (add $max $surge) $size) -}}{{- end -}}
    {{- $unit := dict "name" (printf "%s%s" $prefix $role) "role" $role "pool" $pool "tags" $labels "replicas" $replicas "size" $size "scale" $scale "resources" (mergeOverwrite (deepCopy $v.resources) (default dict $cfg.resources)) -}}
    {{- if and $identity.roleArn (has $role (list "all" "jobs" "media" "api")) -}}
      {{- $_ := set $unit "identity" true -}}
    {{- end -}}
    {{- $units = append $units $unit -}}
  {{- end -}}
{{- end -}}
{{- range $name, $pool := $v.externalPools -}}
  {{- if not $pool.groups -}}{{ fail (printf "Set groups for external pool %s" $name) }}{{- end -}}
  {{- if hasKey $pools $name -}}{{ fail (printf "Pool %s is already local" $name) }}{{- end -}}
  {{- $backend := default "endpoints" $pool.backend -}}
  {{- if and (eq $backend "endpoints") (not $pool.addresses) -}}{{ fail (printf "Set externalPools.%s.addresses" $name) }}{{- end -}}
  {{- if and (eq $backend "externalName") (not $pool.host) -}}{{ fail (printf "Set externalPools.%s.host" $name) }}{{- end -}}
  {{- if or (not (hasKey $pool "tls")) $pool.tls -}}
    {{- if not $pool.tlsHostname -}}{{ fail (printf "Set externalPools.%s.tlsHostname" $name) }}{{- end -}}
    {{- if and (eq $router "ingress") (not $pool.annotations) -}}{{ fail "External pools require the Ingress controller's backend TLS annotations" }}{{- end -}}
  {{- end -}}
  {{- $total = add $total $pool.connections -}}
  {{- range $key := $pool.groups -}}
    {{- if hasKey $groups $key -}}{{ fail (printf "Group %s has two gateway pools" $key) }}{{- end -}}
    {{- $_ := set $groups $key (printf "remote-%s-ws" $name) -}}
  {{- end -}}
{{- end -}}
{{- if gt (len $groups) 16 -}}{{ fail "At most 16 groups can have separate socket routes" }}{{- end -}}
{{- if and $split (gt (int $total) (int (sub $v.database.maxConnections 8))) -}}
  {{- fail (printf "These maxima need %d connections during an upgrade. database.maxConnections is %d with 8 reserved." $total (int $v.database.maxConnections)) -}}
{{- end -}}
{{- if and $remote (gt (int $total) (int $v.connections)) -}}
  {{- fail (printf "This pool release needs %d connections. The site counts %d." $total (int $v.connections)) -}}
{{- end -}}
{{- if $split -}}{{- $units = append $units (dict "name" "peerjs" "role" "peerjs" "replicas" 1) -}}{{- end -}}
{{- if ne $router "none" -}}{{- $units = append $units (dict "name" "deny" "role" "deny" "replicas" 1) -}}{{- end -}}
{{- dict "units" $units "total" $total "drain" $drain "hasSfu" $hasSfu "single" $single "split" $split "remote" $remote "serveTLS" $serveTLS "router" $router "groups" $groups "hasSecret" (not (empty $hasSecret)) | toJson -}}
{{- end -}}
