mock_provider "google" {}
mock_provider "random" {}
mock_provider "external" {}
mock_provider "helm" {}
mock_provider "kubernetes" {}

run "private_stores" {
  command = plan
  variables {
    name      = "trial"
    project   = "test-project"
    region    = "us-central1"
    network   = "projects/test-project/global/networks/test"
    bucket    = "trial-rchat-media"
    namespace = "chat"
    values    = { publicUrl = "https://chat.example.org", hostnames = ["chat.example.org"] }
  }

  assert {
    condition = (
      !google_sql_database_instance.site.settings[0].ip_configuration[0].ipv4_enabled &&
      google_sql_database_instance.site.settings[0].ip_configuration[0].ssl_mode == "ENCRYPTED_ONLY" &&
      google_memorystore_instance.site.mode == "CLUSTER_DISABLED" &&
      google_memorystore_instance.site.transit_encryption_mode == "SERVER_AUTHENTICATION" &&
      google_memorystore_instance.site.authorization_mode == "TOKEN_AUTH" &&
      google_storage_bucket.media.versioning[0].enabled
    )
    error_message = "The private stores need TLS, a single nonclustered bus and bucket versioning."
  }
}
