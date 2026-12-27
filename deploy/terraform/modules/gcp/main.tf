terraform {
  required_version = ">= 1.7.0"
  required_providers {
    helm       = { source = "hashicorp/helm", version = ">= 2.13, < 4" }
    kubernetes = { source = "hashicorp/kubernetes", version = ">= 2.29, < 4" }
    google     = { source = "hashicorp/google", version = "~> 8.12" }
    external   = { source = "hashicorp/external", version = "~> 2.3" }
    random     = { source = "hashicorp/random", version = "~> 3.6" }
  }
}

variable "name" {
  type = string
  validation {
    condition     = can(regex("^[a-z][a-z0-9-]{0,22}[a-z0-9]$", var.name))
    error_message = "Use 2 to 24 characters for the service account prefix."
  }
}

variable "namespace" {
  type = string
}

variable "project" {
  type = string
}

variable "region" {
  type = string
}

variable "network" {
  description = "Existing VPC ID, projects/PROJECT/global/networks/NAME, with private services access and a Memorystore PSC policy."
  type        = string
}

variable "bucket" {
  type = string
}

variable "max_connections" {
  type    = number
  default = 500
}

variable "values" {
  description = "Public chart settings including publicUrl, hostnames, trustedProxies, networkPolicy and router."
  type        = any
}

variable "secrets" {
  type      = map(string)
  sensitive = true
  default   = {}
}

resource "random_password" "postgres" {
  length  = 40
  special = false
}

resource "google_sql_database_instance" "site" {
  project             = var.project
  name                = var.name
  region              = var.region
  database_version    = "POSTGRES_16"
  deletion_protection = true

  settings {
    tier              = "db-custom-2-8192"
    availability_type = "REGIONAL"
    disk_autoresize   = true
    backup_configuration {
      enabled                        = true
      point_in_time_recovery_enabled = true
    }
    database_flags {
      name  = "max_connections"
      value = tostring(var.max_connections)
    }
    ip_configuration {
      ipv4_enabled    = false
      private_network = var.network
      ssl_mode        = "ENCRYPTED_ONLY"
    }
  }
}

resource "google_sql_database" "site" {
  project  = var.project
  name     = "rchat"
  instance = google_sql_database_instance.site.name
}

resource "google_sql_user" "site" {
  project  = var.project
  name     = "rchat"
  instance = google_sql_database_instance.site.name
  password = random_password.postgres.result
}

resource "google_memorystore_instance" "site" {
  project                 = var.project
  instance_id             = var.name
  location                = var.region
  mode                    = "CLUSTER_DISABLED"
  shard_count             = 1
  replica_count           = 1
  node_type               = "STANDARD_SMALL"
  transit_encryption_mode = "SERVER_AUTHENTICATION"
  server_ca_mode          = "GOOGLE_MANAGED_PER_INSTANCE_CA"
  authorization_mode      = "TOKEN_AUTH"

  desired_auto_created_endpoints {
    network    = var.network
    project_id = var.project
  }
}

# The Google provider exposes the private endpoints and CA, but not the
# generated Valkey token. Read the newest active version on each refresh.
locals {
  read_token = <<-SH
      read_valkey_token() { gcloud memorystore instances token-auth-users auth-tokens "$@"; }
      name=$(read_valkey_token list "$@" --filter=state=ACTIVE --sort-by=~createTime --limit=1 --format='value(name.basename())')
      test -n "$name"
      read_valkey_token describe "$name" "$@" --format='json(token)'
    SH
}

data "external" "valkey" {
  depends_on = [google_memorystore_instance.site]
  program = [
    "sh", "-ec", local.read_token, "valkey", "--token-auth-user=default", "--project=${var.project}",
    "--instance=${google_memorystore_instance.site.instance_id}", "--location=${var.region}"
  ]
}

locals {
  connections = flatten([for endpoint in google_memorystore_instance.site.endpoints : endpoint.connections[*].psc_auto_connection])
  primary     = one([for connection in local.connections : connection if connection.connection_type == "CONNECTION_TYPE_PRIMARY"])
  token       = sensitive(data.external.valkey.result.token)
  ca_chains   = flatten(google_memorystore_instance.site.managed_server_ca[*].ca_certs)
}

resource "google_storage_bucket" "media" {
  project                     = var.project
  name                        = var.bucket
  location                    = var.region
  uniform_bucket_level_access = true
  public_access_prevention    = "enforced"
  versioning {
    enabled = true
  }
}

resource "google_service_account" "media" {
  project    = var.project
  account_id = "${var.name}-media"
}

resource "google_storage_bucket_iam_member" "media" {
  bucket = google_storage_bucket.media.name
  member = "serviceAccount:${google_service_account.media.email}"
  role   = "roles/storage.objectUser"
}

resource "google_storage_hmac_key" "media" {
  project               = var.project
  service_account_email = google_service_account.media.email
}

module "site" {
  providers = {
    helm       = helm
    kubernetes = kubernetes
  }
  source    = "../kubernetes"
  name      = var.name
  namespace = var.namespace
  values = merge(var.values, {
    mode     = "split"
    database = merge(try(var.values.database, {}), { bundled = "none", maxConnections = var.max_connections })
    valkey   = { bundled = false }
  })
  ca_certificates = {
    # Only the public server certificate goes into the mounted CA bundle.
    database = nonsensitive(google_sql_database_instance.site.server_ca_cert[0].cert)
    valkey   = join("\n", flatten(local.ca_chains[*].certificates))
  }
  secrets = merge(var.secrets, {
    DATABASE_URL  = "postgres://${google_sql_user.site.name}:${random_password.postgres.result}@${google_sql_database_instance.site.private_ip_address}:5432/${google_sql_database.site.name}?sslmode=verify-ca"
    REDIS_URL     = "rediss://:${urlencode(local.token)}@${local.primary.ip_address}:${local.primary.port}"
    S3_ENDPOINT   = "https://storage.googleapis.com"
    S3_REGION     = "auto"
    S3_BUCKET     = google_storage_bucket.media.name
    S3_ACCESS_KEY = google_storage_hmac_key.media.access_id
    S3_SECRET_KEY = google_storage_hmac_key.media.secret
  })
  depends_on = [google_storage_bucket_iam_member.media]
}

output "url" {
  value = module.site.url
}

output "read_secret_command" {
  value = module.site.read_secret_command
}
