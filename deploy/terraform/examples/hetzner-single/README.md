# One Hetzner server

Set `HCLOUD_TOKEN` in your environment and follow the [planning steps](../..). Use your own hostname, existing SSH key and operator IP range in `terraform.tfvars`. Leave out both SSH settings for console-only access.

```hcl
site = {
  name      = "chat"
  hostname  = "chat.example.org"
  location  = "fsn1"
  ssh_keys  = ["operator"]
  ssh_cidrs = ["192.0.2.7/32"]
  relay     = false
}
```

Point the DNS A record at the `ipv4` output. Check `systemctl status rchat` on the server. From `/etc/rchat`, run `docker compose exec rchat /app/server user create yourname` and sign in at the `url` output.
