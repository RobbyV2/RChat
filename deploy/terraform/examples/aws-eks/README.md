# Existing EKS cluster

Follow the [AWS prerequisites](../../modules/aws) and [planning steps](../..). The AWS CLI and Terraform provider must select the same account. Use the existing namespace, Ingress controller, TLS Secret, private subnets and client security group. Replace all example values in `terraform.tfvars`.

```hcl
site = {
  name                     = "chat"
  namespace                = "chat"
  region                   = "eu-west-1"
  cluster_name             = "production"
  client_security_group_id = "sg-0123456789abcdef0"
  subnet_ids               = ["subnet-0123456789abcdef0", "subnet-0123456789abcdef1"]
  bucket                   = "replace-with-a-unique-name"
  rds_ca_path              = "./eu-west-1-bundle.pem"
  hostname                 = "chat.example.org"
  router_namespace         = "traefik"
  proxy_cidrs              = "10.24.1.0/24"
  tls_secret               = "chat-tls"
}
```
