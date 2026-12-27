# AWS

Requires RChat 0.9.0 or later for TLS and AWS web identity. Use the [EKS example](../../examples/aws-eks) with an existing IAM OIDC provider for the cluster. Supply private subnets in two availability zones, the security group used by RChat, and the [regional RDS CA bundle](https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/UsingWithRDS.SSL.html).

The site uses a dedicated PostgreSQL 16 instance and its initial database owner. Treat the site Secret as privileged. The chart and RDS share `max_connections`. Reboot RDS after changing this static parameter before increasing chart maxima. The [Valkey replication group](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/elasticache_replication_group) uses TLS with cluster mode disabled. The service account can read, write and delete objects under `media/` and `sealed/`. RDS deletion protection and bucket versioning are enabled.
