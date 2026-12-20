# Kubernetes routes

Set the host in `ingress.yaml`, the public URL and trusted proxy range in `config.yaml`, and the controller selectors in `networkpolicy.yaml`. `ingress.yaml` is for ingress-nginx: it sets one-hour WebSocket timeouts, a 26 MB request size and a limit of 2 requests a second per client address on the sign-in, upload, invite and join paths. Raise `proxy-body-size` with `UPLOAD_MAX_MIB` or `P2P_BACKUP_MAX_MIB`. For Traefik, set `spec.ingressClassName: traefik`, select your Traefik namespace and pods, remove the `nginx.ingress.kubernetes.io` annotations and set the same timeouts, request size and limits on Traefik.

To use a Gateway instead, replace `ingress.yaml` with `httproute.yaml` in `kustomization.yaml`. Set the parent Gateway and host. Its listener must accept routes from the release namespace and serve the site's certificate. Configure long WebSocket timeouts on the Gateway if the controller lacks HTTPRoute timeouts.

Both routers send private paths to an isolated service that returns 404. Application limits apply per process. `ingress.yaml` and nginx in Compose also limit the zones in `../routes.json` across all copies. With a Gateway or the Helm chart, set those limits on the controller. Behind an L7 load balancer that appends to `X-Forwarded-For`, merge `ingress-nginx.example.yaml` into the controller's settings.

## Change routes

Edit `deploy/routes.json` and run `bun scripts/deploy_routes.mjs` at the repository root. This replaces the example Ingress, HTTPRoute, chart route list and nginx locations. Keep site edits in an overlay.

## Move a split installation to Helm

1. Install the chart under a different release name with `mode: split`, `router.kind: none` and the existing Secret, database and bus. Include both sets of pods in the database connection budget. Keep one active PeerJS service.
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
        path: /spec/rules/8/matches/0/path/value
        value: /
      - op: remove
        path: /spec/rules/8
```

Replace the example names, certificate Secret and GatewayClass. Use a certificate covering both names and a cookie domain with only trusted subdomains. Update the NetworkPolicy selectors and the trusted Envoy addresses in the check service and RChat. Configure the gateway to overwrite client-supplied forwarding headers. Leave `FEATURE_POW_PAGES=off`.

The external check applies only to the pages route. The adapter preserves the original URI for Anubis. The challenge runs on its own hostname. Verify that the policy and routes report Accepted, that the admin Network check shows your client address, and that `/api/v1/ready` returns JSON while a new browser visiting `/login/` returns to that page after the challenge. Keep `/forward-auth` disabled unless you also configure a dedicated authenticated route for it.
