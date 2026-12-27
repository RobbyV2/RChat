# Google Cloud

Requires RChat 0.9.0 or later for database and bus TLS. The [GKE example](../../examples/gke) needs private services access for Cloud SQL, an existing regional service connection policy for Memorystore on the VPC, and the Cloud SQL, Memorystore, IAM and Storage APIs. Use a current authenticated Google Cloud CLI with permission to [read Valkey tokens](https://docs.cloud.google.com/memorystore/docs/valkey/manage-basic-auth). Terraform reads the newest active token on refresh.

Cloud SQL uses a private IP and the instance CA with `verify-ca`. The module selects the [primary Valkey endpoint](https://docs.cloud.google.com/memorystore/docs/valkey/connect-instance) and mounts its CA. The private versioned bucket uses a dedicated service account with HMAC credentials for the S3 API. Back up state and restrict access to it.
