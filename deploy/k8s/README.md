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
