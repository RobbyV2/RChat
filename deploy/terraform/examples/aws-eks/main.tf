terraform {
  required_version = ">= 1.7.0"
  required_providers {
    aws        = { source = "hashicorp/aws", version = "~> 6.0" }
    helm       = { source = "hashicorp/helm", version = "~> 3.0" }
    kubernetes = { source = "hashicorp/kubernetes", version = "~> 3.0" }
  }
}

variable "site" {
  type = object({
    name                     = string
    namespace                = string
    region                   = string
    cluster_name             = string
    client_security_group_id = string
    subnet_ids               = list(string)
    bucket                   = string
    rds_ca_path              = string
    hostname                 = string
    router_namespace         = string
    proxy_cidrs              = string
    tls_secret               = string
  })
}

provider "aws" {
  region = var.site.region
}

data "aws_eks_cluster" "target" {
  name = var.site.cluster_name
}

locals {
  host = data.aws_eks_cluster.target.endpoint
  ca   = base64decode(data.aws_eks_cluster.target.certificate_authority[0].data)
  exec = {
    api_version = "client.authentication.k8s.io/v1beta1"
    command     = "aws"
    args        = ["eks", "get-token", "--cluster-name", var.site.cluster_name, "--region", var.site.region]
  }
}

provider "kubernetes" {
  host                   = local.host
  cluster_ca_certificate = local.ca
  exec {
    api_version = local.exec.api_version
    command     = local.exec.command
    args        = local.exec.args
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
    aws        = aws
    helm       = helm
    kubernetes = kubernetes
  }
  source                   = "../../modules/aws"
  name                     = var.site.name
  namespace                = var.site.namespace
  cluster_name             = var.site.cluster_name
  subnet_ids               = var.site.subnet_ids
  client_security_group_id = var.site.client_security_group_id
  bucket                   = var.site.bucket
  rds_ca_bundle            = file(pathexpand(var.site.rds_ca_path))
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
