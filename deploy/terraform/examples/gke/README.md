# Existing GKE cluster

Follow the [Google Cloud prerequisites](../../modules/gcp) and [planning steps](../..). Install the GKE authentication plugin and select the same account for Terraform and gcloud. Use an existing namespace, Ingress controller and TLS Secret. Replace all example values in `terraform.tfvars`.

```hcl
site = {
  name             = "chat"
  namespace        = "chat"
  project          = "my-project"
  region           = "us-central1"
  cluster_name     = "production"
  cluster_location = "us-central1"
  network          = "projects/my-project/global/networks/production"
  bucket           = "replace-with-a-unique-name"
  hostname         = "chat.example.org"
  router_namespace = "traefik"
  proxy_cidrs      = "10.24.1.0/24"
  tls_secret       = "chat-tls"
}
```
