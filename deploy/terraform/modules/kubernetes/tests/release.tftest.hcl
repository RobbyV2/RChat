mock_provider "helm" {}
mock_provider "kubernetes" {}

variables {
  name      = "trial"
  namespace = "chat"
  values = {
    mode      = "split"
    publicUrl = "https://chat.example.org"
    hostnames = ["chat.example.org"]
    database  = { maxConnections = 320, poolPerCopy = 6 }
  }
}

run "existing_secret" {
  command = plan
  variables {
    existing_secret = "managed-elsewhere"
  }

  assert {
    condition = (
      length(kubernetes_secret_v1.site) == 0 &&
      yamldecode(helm_release.site.values[0]).existingSecret == "managed-elsewhere" &&
      output.url == "https://chat.example.org"
    )
    error_message = "Keep an external Secret out of Terraform and reference it by name."
  }
}

run "tls_stores" {
  command = plan
  variables {
    secrets = {
      DATABASE_URL = "postgres://db.example.org/chat?sslmode=verify-full"
      REDIS_URL    = "rediss://valkey.example.org"
    }
    ca_certificates = {
      database = "-----BEGIN CERTIFICATE-----\nexample\n-----END CERTIFICATE-----"
      valkey   = "-----BEGIN CERTIFICATE-----\nexample\n-----END CERTIFICATE-----"
    }
  }

  assert {
    condition = (
      length(kubernetes_secret_v1.site) == 1 &&
      local.stores.database.maxConnections == 320 &&
      local.stores.database.poolPerCopy == 6 &&
      local.stores.database.caConfigMap == "trial-database-ca" &&
      local.stores.valkey.caConfigMap == "trial-valkey-ca"
    )
    error_message = "Adding CA mounts must preserve the connection budget."
  }
}

run "inline_values_rejected" {
  command = plan
  variables {
    values = { secrets = { REDIS_URL = "rediss://private.example.org" } }
  }
  expect_failures = [var.values]
}

run "missing_store_credentials" {
  command         = plan
  expect_failures = [helm_release.site]
}

run "single" {
  command = plan
  variables {
    values = {}
  }

  assert {
    condition     = length(kubernetes_secret_v1.site) == 0 && yamldecode(helm_release.site.values[0]).existingSecret == ""
    error_message = "A default SQLite release needs no empty Secret."
  }
}
