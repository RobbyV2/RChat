variables {
  hostname    = "chat.example.org"
  data_device = "/dev/disk/by-id/volume-123"
}

run "single" {
  command = plan

  assert {
    condition     = startswith(output.user_data, "#cloud-config\n") && output.url == "https://chat.example.org"
    error_message = "The VM needs a cloud-config document and the public HTTPS origin."
  }

  assert {
    condition = (
      join(",", local.compose.services.caddy.ports) == "443:443" &&
      length(local.compose.services.rchat.ports) == 0 &&
      local.compose.services.rchat.environment.TRUSTED_PROXIES == local.compose.services.caddy.networks.default.ipv4_address &&
      strcontains(local.caddyfile, "chat.example.org {") && strcontains(local.caddyfile, "_rchat")
    )
    error_message = "Only Caddy publishes a port and handles the private path denial."
  }

  assert {
    condition = (
      strcontains(local.mount, "What=/dev/disk/by-id/volume-123") &&
      strcontains(local.service, "mountpoint -q /srv/rchat") &&
      contains(local.compose.services.rchat.volumes, "/srv/rchat/data:/data") &&
      !strcontains(output.user_data, "mkfs")
    )
    error_message = "The service must wait for its existing data volume."
  }
}

run "relay_and_bucket" {
  command = plan
  variables {
    relay_public_ip = "203.0.113.10"
    object_storage  = { endpoint = "https://storage.example.org", bucket = "files", region = "local" }
  }

  assert {
    condition = (
      local.compose.services.rchat.environment.RELAY_PUBLIC_IP == "203.0.113.10" &&
      contains(local.compose.services.rchat.ports, "49160-49415:49160-49415/udp") &&
      local.compose.services.rchat.environment.S3_BUCKET == "files" &&
      contains(local.compose.services.rchat.env_file, "/srv/rchat/storage.env") &&
      !strcontains(output.user_data, "S3_SECRET_KEY")
    )
    error_message = "Relay ports and the storage settings must be opt-in. Keep keys off cloud-init."
  }
}

run "invalid_hostname" {
  command = plan
  variables {
    hostname = "https://chat.example.org"
  }
  expect_failures = [var.hostname]
}
