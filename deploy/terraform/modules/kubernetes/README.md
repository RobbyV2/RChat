# Kubernetes

Configure the Helm and Kubernetes providers for the same cluster. Supply `name`, an existing `namespace` and public [chart values](../../../helm/rchat/README.md). The local chart is the default. For a published chart set `chart = { source = "rchat", repository = "https://charts.example.org", version = "0.2.0" }`.

Pass server secrets in the sensitive `secrets` map, or use `existing_secret` and change `secret_revision` when you rotate it. PEM bundles in `ca_certificates.database` and `ca_certificates.valkey` mount in the migration Job and server pods. Changes to managed Secrets or CA ConfigMaps trigger a rollout.
