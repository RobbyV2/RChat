# Hetzner Cloud

The [single-site example](../../examples/hetzner-single) uses the [VM module](../vm) with an attached, deletion-protected volume. Its IPv4 firewall allows HTTPS and optionally relay UDP. Configure both `ssh_keys` and `ssh_cidrs` to allow SSH. Otherwise use the provider console.

For Object Storage pass `object_storage = { location = "fsn1", bucket = "my-private-bucket" }` or the output of the optional [bucket module](bucket). Put the runtime keys on the volume as described in the VM instructions. Keep the bucket and volume through server replacements.
