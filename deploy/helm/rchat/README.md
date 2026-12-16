# RChat on Kubernetes

Use Helm 3 and Kubernetes 1.27 or later. Select an image built from the matching server source. Set `image.digest` to pin it. The example tag `weekly` follows a moving build.

## One copy

```sh
helm upgrade --install chat deploy/helm/rchat -n chat --create-namespace --set router.kind=none --wait
kubectl -n chat exec -it deploy/chat-all -- /app/server user create yourname
kubectl -n chat port-forward svc/chat-all 3000:3000
```

Open http://localhost:3000 and change the temporary password. The first account manages the site. Sign-up starts closed. The data claim survives removal of the chart. To reuse a claim, set `storage.existingClaim`.

For automatic encrypted backups set `env.BACKUP_RECIPIENTS` to your age public recipient and `backup.sqlite.hours` to the interval. Copy the archives under `/data/backups` off the volume. Store the age identity and `/data/rchat.db.keys` separately.

## Public address

Set `publicUrl`, `hostnames`, `networkPolicy.routerNamespace`, `networkPolicy.routerLabels` and the controller's CIDRs in `trustedProxies`. Trust only controllers that overwrite client forwarding headers. Use a CNI that enforces NetworkPolicy.

With a Gateway and allowed `parentRefs`, `router.kind: auto` uses Gateway API when available. Otherwise it uses Ingress. Shared Gateway listeners supply TLS and allow the release namespace. For Ingress or a chart-owned Gateway, set `router.tls.secretName` to a certificate covering the hosts or `router.tls.certManagerIssuer` to a ClusterIssuer. A chart-owned Gateway also takes `router.gateway.create: true` and `router.gateway.className`.

Keep site-wide rate limits on the controller. Use the zones in `deploy/routes.json`. Allow WebSocket upgrades, long socket timeouts and the largest request size in your upload and P2P backup settings. Internal and metrics paths go to a service that returns 404.

## Shared roles

Create a Secret in the release namespace with `DATABASE_URL` and `REDIS_URL`. Put signing, encryption, storage and service keys there too. Keep private values out of `env`, which goes into a ConfigMap. Increment `secretRevision` after rotating an external Secret.

```yaml
mode: split
publicUrl: https://chat.example.org
hostnames: [chat.example.org]
existingSecret: chat-site
database: { maxConnections: 500, poolPerCopy: 8 }
router:
  kind: ingress
  ingress: { className: traefik }
  tls: { secretName: chat-tls }
networkPolicy: { routerNamespace: traefik }
```

Save as `values.private.yaml`. Run `helm upgrade --install chat deploy/helm/rchat -f values.private.yaml -n chat --wait` and open your public URL. For a new site, create the first account in `deploy/chat-api`. Run `helm test chat -n chat` to request readiness from each service.

Leave `roles` empty for the standard split, or supply all seven roles with replica counts and optional autoscalers. The chart reserves eight Postgres slots and counts every role at its maximum plus upgrade capacity. Size each read replica separately. CPU scaling uses Metrics Server. Gateway `autoscale.socketsPerCopy` uses the Prometheus adapter or KEDA when the KEDA API and `metrics.prometheusAddress` are present.

Use `database.bundled: cnpg` with the CloudNativePG operator to provision Postgres. For `valkey.bundled: true`, supply a URL-safe `VALKEY_PASSWORD` in the Secret. The bundled bus uses a private cluster network. For external TLS stores, set `database.caConfigMap` and `valkey.caConfigMap` to ConfigMaps with a `ca.crt` key.

An external Secret and external stores allow a migration hook before install or upgrade. Bundled stores and inline credentials use a regular Job alongside startup. All copies take the schema lock. Keep database backups before upgrades.

## Uploads on AWS

Set `webIdentity.roleArn`, `webIdentity.region` and `webIdentity.bucket` together. Leave S3 and AWS settings out of the site Secret. The chart creates a service account named `<release>-media` and projects tokens for AWS only on the API, media, jobs and single-copy deployments. The trust policy should accept only `system:serviceaccount:<namespace>:<release>-media` from the cluster's OIDC provider with audience `sts.amazonaws.com`. Grant read, write and delete on the bucket's `media/*` objects. With restricted egress, include the S3 endpoint networks in `networkPolicy.egressTo` and the regional STS endpoint networks in `networkPolicy.stsCidrs`.

## Operations

For Prometheus Operator set `metrics.enabled` and `metrics.serviceMonitor`. Supply a Secret containing `METRICS_TOKEN` through `metrics.tokenSecret`, or specify direct scraper networks in `metrics.peers`. Set `metrics.scrapeNamespace` to the scraper's namespace. Trusted proxy addresses require the token.

For a Postgres dump, set `backup.postgres.schedule` to a CronJob schedule and `backup.postgres.s3` to the target S3 prefix.

- In `backup.postgres.databaseSecret`, name a Secret with the dump user's `host`, `port`, `dbname`, `username` and `password`. Give that user read access to every table. External databases need a certificate trusted by the dump image or `database.caConfigMap`. Bundled Postgres defaults to the operator's application Secret and requires TLS.
- In `backup.postgres.credentialsSecret`, name a separate Secret with upload-only `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION` and optional `AWS_SESSION_TOKEN`. Only the uploader receives these credentials.

Use a Postgres 16 or newer client at least as new as the database. Dumps use temporary pod storage. Enable bucket versioning and a retention policy. Keep database keys and object storage backups separately.

## Remote gateways

In the main release, set `externalPools.<name>` with `groups`, `connections`, private load balancer IPs in `addresses` and the certificate name in `tlsHostname`. Use Gateway API 1.4 or later for BackendTLSPolicy. For Ingress, supply the controller's backend TLS and hostname verification annotations under that pool. Only disable TLS on an independently encrypted link.

In the remote release use `mode: pool`, `router.kind: none`, the matching `pool`, `connections` and `groups`, and `roles.gateway`. Set `allowFrom` to the main router's CIDRs. Set `networkPolicy.egress: restricted` and `networkPolicy.egressTo` to the store networks. Use `rediss://` and verified Postgres URLs across clusters. Mount a certificate through `tls.secretName`. Set `tls.hostname` and `tls.caConfigMap` for private scraper trust.

Use `service.type: LoadBalancer` and set `service.platform` for internal load balancer annotations. The default is a ClusterIP. Keep TLS termination on the copies unless you configure a load balancer certificate on EKS or Hetzner. Check the provisioned addresses and certificate before routing traffic.
