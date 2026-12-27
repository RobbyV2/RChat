# Optional Hetzner Object Storage

Use the [MinIO provider setup for Hetzner](https://docs.hetzner.com/storage/object-storage/getting-started/creating-a-bucket-minio-terraform/) in the root module with TLS enabled and credentials supplied outside the configuration. Set `location` to the same region as the provider and `bucket` to a unique bucket name. Pass this module's `object_storage` output to the server module. The bucket is private with [versioning](https://docs.hetzner.com/storage/object-storage/howto-protect-objects/protect-versioning/) enabled.
