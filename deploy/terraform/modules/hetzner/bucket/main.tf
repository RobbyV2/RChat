# Keep the S3 provider optional for a site using only the SQLite volume.
terraform {
  required_version = ">= 1.7.0"
  required_providers {
    minio = { source = "aminueza/minio", version = "~> 3.33" }
  }
}

variable "bucket" {
  type = string
}

variable "location" {
  type = string
}

resource "minio_s3_bucket" "media" {
  bucket = var.bucket
  acl    = "private"
}

resource "minio_s3_bucket_versioning" "media" {
  bucket = minio_s3_bucket.media.bucket
  versioning_configuration {
    status = "Enabled"
  }
}

output "object_storage" {
  value = {
    bucket   = minio_s3_bucket_versioning.media.bucket
    location = var.location
  }
}
