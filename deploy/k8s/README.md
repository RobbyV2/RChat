# Kubernetes routes

Use Kubernetes 1.27 or later with a NetworkPolicy-capable CNI. Copy `secrets.env.example` to `secrets.env`, supply the store credentials and set the public URL and trusted proxy networks in `config.yaml`. Match the controller namespace and labels in `networkpolicy.yaml`. Limit trust to controllers that overwrite forwarding headers. The example selectors use Traefik.

Render with `kubectl kustomize deploy/k8s` from the repository root. Use the rendered resources together. The base strips the retired ingress-nginx annotations, class and extra regex Ingresses from the generated `ingress.yaml`. It leaves one portable Ingress with the cluster's default class. Set its host and TLS certificate in a site patch. For Traefik edit `traefik.example.yaml` and enable it under `patches`. Set long WebSocket timeouts, allow uploads and P2P backups up to the configured sizes and apply site-wide rate limits for the zones in `../routes.json` at the controller. Application limits apply per process.

For Gateway API, replace `ingress.yaml` with `httproute.yaml` in `kustomization.yaml` and omit the Traefik patch. Set the parent Gateway and host. Its listener must accept routes from the release namespace and serve the site's certificate. Configure long WebSocket timeouts on the Gateway if the controller lacks HTTPRoute timeouts. Both routers send private paths to an isolated service that returns 404.

## Change routes

Edit `deploy/routes.json` and run `bun scripts/deploy_routes.mjs` at the repository root. This replaces the example Ingress, HTTPRoute, chart route list and nginx locations. Keep site edits in an overlay.

## Move a split installation to Helm

1. Install the [chart](../helm/rchat/README.md) under a different release name with `mode: split`, `router.kind: none` and the existing Secret, database and bus. Include both sets of pods in the database connection budget. Keep one active PeerJS service.
2. Switch the controller to the chart's routes and wait for the new endpoints to become ready. Keep the existing database, bus and Secret available.
3. Remove the original Deployments after their sockets drain. Retain any shared services and storage the new release uses.

## Challenge pages with Envoy Gateway

Install Gateway API and Envoy Gateway with the SecurityPolicy CRD. Use [gateway-anubis.example.yaml](gateway-anubis.example.yaml) alongside [httproute.yaml](httproute.yaml). The latter keeps all the existing role assignments and private-path denials. In an overlay replace `ingress.yaml` with those two resources. Remove the final catch-all rule from the `rchat` HTTPRoute so only `rchat-pages` handles ordinary pages. The following Kustomize patch checks that it is removing the intended rule.

```yaml
patches:
  - target:
      kind: HTTPRoute
      name: rchat
    patch: |-
      - op: test
        path: /spec/rules/10/matches/0/path/value
        value: /
      - op: remove
        path: /spec/rules/10
```

Replace the example names, certificate Secret and GatewayClass. Use a certificate covering both names and a cookie domain with only trusted subdomains. Update the NetworkPolicy selectors and the trusted Envoy addresses in the check service and RChat. Configure the gateway to overwrite client-supplied forwarding headers. Leave `FEATURE_POW_PAGES=off`.

The external check applies only to the pages route. The adapter preserves the original URI for Anubis. The challenge runs on its own hostname. Verify that the policy and routes report Accepted, that the admin Network check shows your client address, and that `/api/v1/ready` returns JSON while a new browser visiting `/login/` returns to that page after the challenge. Keep `/forward-auth` disabled unless you also configure a dedicated authenticated route for it.
