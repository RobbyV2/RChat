# Deploy RChat with Terraform

Use Terraform 1.7 or later from this repository. The [Kubernetes module](modules/kubernetes) uses the [RChat chart](../helm/rchat) and the [VM module](modules/vm) uses the [Caddy example](../caddy). Keep those directories together.

| Start with                               | What it creates                                                                           |
| ---------------------------------------- | ----------------------------------------------------------------------------------------- |
| [AWS EKS](examples/aws-eks)              | A split site on an existing cluster with private RDS, ElastiCache, S3 and IRSA            |
| [Google GKE](examples/gke)               | A split site on an existing cluster with private Cloud SQL, Memorystore and Cloud Storage |
| [Hetzner Cloud](examples/hetzner-single) | A single Linux VM with Docker, Caddy, an independent data volume and a firewall           |

In the example directory, create a private `terraform.tfvars` file with the `site` object described in its README. Configure your provider credentials outside the file. Use an encrypted, access-controlled state backend. Terraform state and saved plans can contain database passwords, Valkey tokens, storage keys and Kubernetes Secret contents. The examples output a URL and either the server address or a command to read the Secret. Treat that command's output as private.

Run `terraform init`, `terraform validate` and `terraform plan`. Review the selected account, cluster, network, backup options and cost before applying. Cloud modules provision billable services. Point DNS to the controller or server, then follow the [first account instructions](../helm/rchat/README.md) or the VM example. Keep sign-up closed until that account exists.

For offline checks after provider installation, run `terraform fmt -check -recursive` here, `terraform validate` and `tflint` in each module and example, and `terraform test` in `modules/vm`, `modules/kubernetes`, `modules/aws`, `modules/gcp` and `modules/hetzner`. The tests render plans with local data or mock providers. A passing plan does not verify network reachability, DNS, cloud quotas or certificate issuance.
