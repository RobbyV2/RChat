terraform {
  required_version = ">= 1.7.0"
  required_providers {
    helm       = { source = "hashicorp/helm", version = ">= 2.13, < 4" }
    kubernetes = { source = "hashicorp/kubernetes", version = ">= 2.29, < 4" }
    aws        = { source = "hashicorp/aws", version = "~> 6.0" }
    random     = { source = "hashicorp/random", version = "~> 3.6" }
  }
}

variable "name" {
  type = string
}

variable "namespace" {
  type = string
}

variable "cluster_name" {
  type = string
}

variable "client_security_group_id" {
  description = "Security group on the RChat pods or their worker nodes."
  type        = string
}

variable "subnet_ids" {
  description = "Private subnets in the cluster VPC spanning two or more zones."
  type        = list(string)
}

variable "bucket" {
  type = string
}

variable "rds_ca_bundle" {
  description = "PEM contents of the RDS regional CA bundle."
  type        = string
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
  description = "Additional secret server settings. The module owns the database, bus and S3 settings."
  type        = map(string)
  sensitive   = true
  default     = {}
  validation {
    condition     = alltrue([for key in keys(var.secrets) : !startswith(key, "AWS_") && !startswith(key, "S3_")])
    error_message = "The chart provides the media identity through IRSA."
  }
}

data "aws_region" "current" {}
data "aws_eks_cluster" "site" {
  name = var.cluster_name
}
data "aws_iam_openid_connect_provider" "cluster" {
  url = data.aws_eks_cluster.site.identity[0].oidc[0].issuer
}

resource "aws_security_group" "stores" {
  name_prefix = "${var.name}-stores-"
  vpc_id      = data.aws_eks_cluster.site.vpc_config[0].vpc_id
}

resource "aws_vpc_security_group_ingress_rule" "stores" {
  for_each                     = { postgres = 5432, valkey = 6379 }
  security_group_id            = aws_security_group.stores.id
  referenced_security_group_id = var.client_security_group_id
  ip_protocol                  = "tcp"
  from_port                    = each.value
  to_port                      = each.value
}

resource "random_password" "store" {
  for_each = toset(["postgres", "valkey"])
  length   = 40
  special  = false
}

resource "aws_db_subnet_group" "site" {
  name       = var.name
  subnet_ids = var.subnet_ids
}

resource "aws_db_parameter_group" "site" {
  name   = "${var.name}-pg16"
  family = "postgres16"
  parameter {
    name         = "max_connections"
    value        = tostring(var.max_connections)
    apply_method = "pending-reboot"
  }
  parameter {
    name         = "rds.force_ssl"
    value        = "1"
    apply_method = "pending-reboot"
  }
}

resource "aws_db_instance" "site" {
  identifier                = var.name
  engine                    = "postgres"
  engine_version            = "16"
  instance_class            = "db.m7g.large"
  allocated_storage         = 50
  max_allocated_storage     = 500
  storage_encrypted         = true
  multi_az                  = true
  publicly_accessible       = false
  db_subnet_group_name      = aws_db_subnet_group.site.name
  vpc_security_group_ids    = [aws_security_group.stores.id]
  parameter_group_name      = aws_db_parameter_group.site.name
  backup_retention_period   = 7
  deletion_protection       = true
  final_snapshot_identifier = "${var.name}-final"
  db_name                   = "rchat"
  username                  = "rchat"
  password                  = random_password.store["postgres"].result
}

resource "aws_elasticache_subnet_group" "site" {
  name       = var.name
  subnet_ids = var.subnet_ids
}

resource "aws_elasticache_replication_group" "site" {
  replication_group_id       = var.name
  description                = "RChat realtime bus and job queue"
  engine                     = "valkey"
  engine_version             = "8.0"
  node_type                  = "cache.m7g.large"
  cluster_mode               = "disabled"
  num_cache_clusters         = 2
  automatic_failover_enabled = true
  multi_az_enabled           = true
  at_rest_encryption_enabled = true
  transit_encryption_enabled = true
  transit_encryption_mode    = "required"
  auth_token                 = random_password.store["valkey"].result
  auth_token_update_strategy = "SET"
  security_group_ids         = [aws_security_group.stores.id]
  subnet_group_name          = aws_elasticache_subnet_group.site.name
  snapshot_retention_limit   = 7
}

resource "aws_s3_bucket" "media" {
  bucket = var.bucket
}

resource "aws_s3_bucket_versioning" "media" {
  bucket = aws_s3_bucket.media.id
  versioning_configuration {
    status = "Enabled"
  }
}

resource "aws_s3_bucket_public_access_block" "media" {
  bucket                  = aws_s3_bucket.media.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

locals {
  issuer = trimprefix(data.aws_eks_cluster.site.identity[0].oidc[0].issuer, "https://")
}

resource "aws_iam_role" "media" {
  name_prefix = "${var.name}-media-"
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Action    = "sts:AssumeRoleWithWebIdentity"
      Principal = { Federated = data.aws_iam_openid_connect_provider.cluster.arn }
      Condition = {
        StringEquals = {
          "${local.issuer}:aud" = "sts.amazonaws.com"
          "${local.issuer}:sub" = "system:serviceaccount:${var.namespace}:${var.name}-media"
        }
      }
    }]
  })
}

resource "aws_iam_role_policy" "media" {
  role = aws_iam_role.media.id
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect   = "Allow"
      Action   = ["s3:GetObject", "s3:PutObject", "s3:DeleteObject"]
      Resource = [for prefix in ["media", "sealed"] : "${aws_s3_bucket.media.arn}/${prefix}/*"]
    }]
  })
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
    webIdentity = {
      roleArn = aws_iam_role.media.arn
      region  = data.aws_region.current.region
      bucket  = aws_s3_bucket.media.id
    }
  })
  ca_certificates = { database = var.rds_ca_bundle }
  secrets = merge(var.secrets, {
    DATABASE_URL = "postgres://rchat:${random_password.store["postgres"].result}@${aws_db_instance.site.endpoint}/rchat?sslmode=verify-full"
    REDIS_URL    = "rediss://:${random_password.store["valkey"].result}@${aws_elasticache_replication_group.site.primary_endpoint_address}:6379"
  })
  depends_on = [
    aws_vpc_security_group_ingress_rule.stores, aws_iam_role_policy.media,
    aws_s3_bucket_public_access_block.media, aws_s3_bucket_versioning.media
  ]
}

output "url" {
  value = module.site.url
}

output "read_secret_command" {
  value = module.site.read_secret_command
}
