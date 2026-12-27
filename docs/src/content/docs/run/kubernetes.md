---
title: Kubernetes
description: The kustomize base in deploy/k8s with one Deployment per role.
sidebar:
  order: 5
---

`deploy/k8s` is a kustomize base in the namespace `rchat`: one Deployment per role, a PeerJS pod, Valkey, network policies, an Ingress and autoscalers for the `api`, `gateway` and `web` Deployments. Postgres is external; pods connect via `DATABASE_URL`.

1. Copy the secrets and fill them in:

   ```sh
   cp deploy/k8s/secrets.env.example deploy/k8s/secrets.env
   ```

   `secrets.env` holds `DATABASE_URL`, `VALKEY_PASSWORD` (`openssl rand -hex 32`), `REDIS_URL` (matching `VALKEY_PASSWORD`), and optionally `DATABASE_REPLICA_URLS` and `INSTANCE_SIGNING_KEY`. Lines are `KEY=value` without quotes.

2. In `deploy/k8s/config.yaml`, replace the two `REPLACE` values: `TRUSTED_PROXIES` (the pod range of your ingress controller) and `PUBLIC_URL` (the address people open). The pods don't start until both are set.

3. In a Kustomize overlay, set the Ingress host and TLS certificate for your site. Set the controller selectors in `networkpolicy.yaml`. For Gateway API, use `httproute.yaml` in `kustomization.yaml` instead and set the host and parent Gateway.

4. Apply the manifests:

   ```sh
   kubectl apply -k deploy/k8s
   ```

The rendered base uses the cluster's default Ingress class. Apply the optional Traefik patch or configure your own controller. Set TLS, long WebSocket timeouts, request sizes and site-wide rate limits at that controller. Allow enough space for both `UPLOAD_MAX_MIB` and `P2P_BACKUP_MAX_MIB` plus request overhead. See `deploy/k8s/README.md` for the routing choices, private paths and migration steps.

For Helm installations, `deploy/helm/rchat` supports a single process, split roles and additional pools. Keep one active PeerJS service during a migration. Include both the old and new pods in the Postgres connection budget until the old copies drain. The examples in `deploy/terraform` cover Kubernetes, AWS, GCP and virtual machines.

The built-in relay is not in the base. `deploy/k8s/relay.yaml` explains how to add the relay as a host-network pod.
