terraform {
  required_version = ">= 1.7.0"
  required_providers {
    helm       = { source = "hashicorp/helm", version = ">= 2.13, < 4" }
    kubernetes = { source = "hashicorp/kubernetes", version = ">= 2.29, < 4" }
  }
}

variable "name" {
  type = string
  validation {
    condition     = can(regex("^[a-z]([a-z0-9-]{0,28}[a-z0-9])?$", var.name))
    error_message = "Use a DNS label starting with a letter and at most 30 characters."
  }
}

variable "namespace" {
  description = "Existing namespace for the site, Secrets and certificates."
  type        = string
  validation {
    condition     = can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", var.namespace))
    error_message = "Use a Kubernetes namespace name."
  }
}

variable "chart" {
  description = "An alternate chart path, OCI URL or chart name and repository. Pin remote versions."
  type = object({
    source     = string
    repository = optional(string)
    version    = optional(string)
  })
  default = null
  validation {
    condition     = var.chart == null ? true : (var.chart.repository == null && !startswith(var.chart.source, "oci://")) || var.chart.version != null
    error_message = "Set chart.version for a remote chart."
  }
}

variable "values" {
  description = "Public Helm values. The module manages the Secret name and rollout revision."
  type        = any
  default     = {}
  validation {
    condition     = alltrue([for key in ["secrets", "existingSecret", "secretRevision"] : !contains(keys(var.values), key)])
    error_message = "Pass credentials through secrets or existing_secret outside the chart values."
  }
}

variable "existing_secret" {
  description = "Name of a separately managed Secret. Set secret_revision after rotating it."
  type        = string
  default     = null
  validation {
    condition     = var.existing_secret == null ? true : can(regex("^[a-z0-9][a-z0-9.-]*$", var.existing_secret))
    error_message = "Use a Kubernetes Secret name."
  }
}

variable "secret_revision" {
  type    = string
  default = ""
}

variable "secrets" {
  type      = map(string)
  sensitive = true
  default   = {}
  validation {
    condition     = alltrue([for key, value in var.secrets : can(regex("^[A-Z][A-Z0-9_]*$", key)) && value != ""])
    error_message = "Secret keys must be environment variable names with nonempty values."
  }
}

variable "ca_certificates" {
  description = "Public PEM bundles to mount for database and/or valkey."
  type        = map(string)
  default     = {}
  validation {
    condition     = alltrue([for key, pem in var.ca_certificates : contains(["database", "valkey"], key) && strcontains(pem, "-----BEGIN CERTIFICATE-----")])
    error_message = "Supply PEM certificates keyed by database or valkey."
  }
}

resource "kubernetes_secret_v1" "site" {
  count = var.existing_secret == null && nonsensitive(length(var.secrets)) > 0 ? 1 : 0
  metadata {
    name      = "${var.name}-site"
    namespace = var.namespace
  }
  data = var.secrets
}

resource "kubernetes_config_map_v1" "ca" {
  for_each = var.ca_certificates
  metadata {
    name      = "${var.name}-${each.key}-ca"
    namespace = var.namespace
  }
  data = { "ca.crt" = each.value }
}

locals {
  secret = var.existing_secret != null ? var.existing_secret : try(kubernetes_secret_v1.site[0].metadata[0].name, "")
  required_keys = concat(
    try(var.values.database.bundled, "none") == "cnpg" ? [] : ["DATABASE_URL"],
    [try(var.values.valkey.bundled, false) ? "VALKEY_PASSWORD" : "REDIS_URL"]
  )
  # Roll on Secret and CA changes without embedding their contents in Helm history.
  revision = sha256(jsonencode([
    var.secret_revision,
    kubernetes_secret_v1.site[*].metadata[0].resource_version,
    { for key, ca in kubernetes_config_map_v1.ca : key => ca.metadata[0].resource_version }
  ]))
  stores = { for key, ca in kubernetes_config_map_v1.ca :
    key => merge(try(var.values[key], {}), { caConfigMap = ca.metadata[0].name })
  }
}

resource "helm_release" "site" {
  name          = var.name
  namespace     = var.namespace
  chart         = var.chart == null ? "${path.module}/../../../helm/rchat" : var.chart.source
  repository    = try(var.chart.repository, null)
  version       = try(var.chart.version, null)
  atomic        = true
  wait_for_jobs = true
  timeout       = 900

  values = [yamlencode(merge(var.values, local.stores, {
    existingSecret = local.secret
    secretRevision = local.revision
  }))]

  lifecycle {
    precondition {
      condition = try(var.values.mode, "single") == "single" || var.existing_secret != null || alltrue([
        for key in local.required_keys : contains(keys(var.secrets), key)
      ])
      error_message = "Supply the database and bus credentials for a shared deployment."
    }
    precondition {
      condition     = var.existing_secret == null || length(var.secrets) == 0
      error_message = "Use either existing_secret or secrets."
    }
  }
}

output "url" {
  value = try(var.values.publicUrl, "http://localhost:3000")
}

output "read_secret_command" {
  value = local.secret == "" ? null : "kubectl -n ${var.namespace} get secret ${local.secret} -o yaml"
}
