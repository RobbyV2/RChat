terraform {
  required_version = ">= 1.7.0"
  required_providers {
    google     = { source = "hashicorp/google", version = "~> 8.12" }
    helm       = { source = "hashicorp/helm", version = "~> 3.0" }
    kubernetes = { source = "hashicorp/kubernetes", version = "~> 3.0" }
  }
}

variable "site" {
  type = object({
    name             = string
    namespace        = string
    project          = string
    region           = string
    cluster_name     = string
    cluster_location = string
    network          = string
    bucket           = string
    hostname         = string
    router_namespace = string
    proxy_cidrs      = string
    tls_secret       = string
  })
}

provider "google" {
  project = var.site.project
  region  = var.site.region
}

data "google_container_cluster" "target" {
  name     = var.site.cluster_name
  location = var.site.cluster_location
}

locals {
  host = "https://${data.google_container_cluster.target.endpoint}"
  ca   = base64decode(data.google_container_cluster.target.master_auth[0].cluster_ca_certificate)
  exec = {
    api_version = "client.authentication.k8s.io/v1beta1"
    command     = "gke-gcloud-auth-plugin"
  }
}

provider "kubernetes" {
  host                   = local.host
  cluster_ca_certificate = local.ca
  exec {
    api_version = local.exec.api_version
    command     = local.exec.command
  }
}

provider "helm" {
  kubernetes = {
    host                   = local.host
    cluster_ca_certificate = local.ca
    exec                   = local.exec
  }
}

module "chat" {
  providers = {
    google     = google
    helm       = helm
    kubernetes = kubernetes
  }
  source    = "../../modules/gcp"
  name      = var.site.name
  namespace = var.site.namespace
  project   = var.site.project
  region    = var.site.region
  network   = var.site.network
  bucket    = var.site.bucket
  values = {
    publicUrl      = "https://${var.site.hostname}"
    hostnames      = [var.site.hostname]
    trustedProxies = var.site.proxy_cidrs
    networkPolicy  = { routerNamespace = var.site.router_namespace }
    router         = { kind = "ingress", tls = { secretName = var.site.tls_secret } }
  }
}

output "url" {
  value = module.chat.url
}

output "read_secret_command" {
  value = module.chat.read_secret_command
}
