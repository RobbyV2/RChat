mock_provider "aws" {
  mock_data "aws_region" {
    defaults = { region = "eu-west-1" }
  }
  mock_data "aws_eks_cluster" {
    defaults = {
      identity   = [{ oidc = [{ issuer = "https://oidc.eks.eu-west-1.amazonaws.com/id/test" }] }]
      vpc_config = [{ vpc_id = "vpc-0123456789abcdef0" }]
    }
  }
}
mock_provider "random" {}
mock_provider "helm" {}
mock_provider "kubernetes" {}

run "private_stores" {
  command = plan
  variables {
    name                     = "trial"
    namespace                = "chat"
    cluster_name             = "test"
    client_security_group_id = "sg-0123456789abcdef0"
    subnet_ids               = ["subnet-0123456789abcdef0", "subnet-0123456789abcdef1"]
    bucket                   = "trial-rchat-media"
    rds_ca_bundle            = "-----BEGIN CERTIFICATE-----\nsample\n-----END CERTIFICATE-----"
    values                   = { publicUrl = "https://chat.example.org", hostnames = ["chat.example.org"] }
  }

  assert {
    condition = (
      !aws_db_instance.site.publicly_accessible &&
      aws_db_instance.site.storage_encrypted &&
      aws_elasticache_replication_group.site.cluster_mode == "disabled" &&
      aws_elasticache_replication_group.site.transit_encryption_enabled &&
      aws_elasticache_replication_group.site.transit_encryption_mode == "required" &&
      aws_s3_bucket_versioning.media.versioning_configuration[0].status == "Enabled"
    )
    error_message = "The stores must stay private with a TLS-only nonclustered bus and versioned media."
  }
}
