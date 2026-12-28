terraform {
  required_version = ">= 1.7.0"
}

variable "hostname" {
  type = string
  validation {
    condition     = can(regex("^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$", var.hostname))
    error_message = "Use the DNS hostname without a scheme or port."
  }
}

variable "image" {
  type    = string
  default = "ghcr.io/robbyv2/rchat:0.9.1"
}

variable "data_device" {
  description = "Stable path to an already formatted ext4 volume. The unit never formats a disk."
  type        = string
  validation {
    condition     = can(regex("^/dev/[A-Za-z0-9_./-]+$", var.data_device)) && !strcontains(var.data_device, "..")
    error_message = "Set an absolute device path under /dev."
  }
}

variable "relay_public_ip" {
  description = "IPv4 address for the optional built-in relay."
  type        = string
  default     = null
  validation {
    condition     = var.relay_public_ip == null ? true : can(cidrnetmask("${var.relay_public_ip}/32"))
    error_message = "Supply the public IPv4 address of the machine."
  }
}

variable "object_storage" {
  description = "Optional S3-compatible store. Keep credentials in /srv/rchat/storage.env on the volume."
  type = object({
    endpoint = string
    region   = string
    bucket   = string
  })
  default = null
}

locals {
  base = yamldecode(file("${path.module}/../../../caddy/compose.yml"))
  # Caddy faces the internet directly. Trust no public forwarding peer.
  caddyfile = replace(replace(file("${path.module}/../../../caddy/Caddyfile"), "192.0.2.10/32", "127.0.0.1/32"), "chat.example.com", var.hostname)
  url       = "https://${var.hostname}"
  compose = {
    networks = local.base.networks
    services = {
      caddy = merge(local.base.services.caddy, {
        ports   = ["443:443"]
        volumes = ["./Caddyfile:/etc/caddy/Caddyfile:ro", "/srv/rchat/certificates:/data", "/srv/rchat/config:/config"]
      })
      rchat = {
        image             = var.image
        stop_grace_period = "40s"
        volumes           = ["/srv/rchat/data:/data"]
        ports             = var.relay_public_ip == null ? [] : ["3478:3478/udp", "49160-49415:49160-49415/udp"]
        env_file          = var.object_storage == null ? [] : ["/srv/rchat/storage.env"]
        environment = merge(local.base.services.rchat.environment, {
          PUBLIC_URL        = local.url
          ALLOWED_HOSTS     = var.hostname
          AUTH_REGISTRATION = "closed"
          }, var.relay_public_ip == null ? {} : {
          RELAY_ENABLED   = "true"
          RELAY_PUBLIC_IP = var.relay_public_ip
          }, var.object_storage == null ? {} : {
          S3_ENDPOINT = var.object_storage.endpoint
          S3_REGION   = var.object_storage.region
          S3_BUCKET   = var.object_storage.bucket
        })
      }
    }
  }

  # The provider can attach the disk after first boot. systemd waits for the
  # device and refuses to start Compose with a missing or unmounted volume.
  mount   = <<-UNIT
    [Unit]
    Description=RChat data volume
    JobRunningTimeoutSec=5min

    [Mount]
    What=${var.data_device}
    Where=/srv/rchat
    Type=ext4
    Options=nodev,nosuid
  UNIT
  service = <<-UNIT
    [Unit]
    Description=RChat and Caddy
    Requires=docker.service srv-rchat.mount
    After=network-online.target docker.service srv-rchat.mount
    Wants=network-online.target
    BindsTo=srv-rchat.mount

    [Service]
    WorkingDirectory=/etc/rchat
    ExecStartPre=/usr/bin/mountpoint -q /srv/rchat
    ExecStartPre=/usr/bin/install -d -o 10001 -g 10001 -m 0700 /srv/rchat/data
    ExecStart=/usr/bin/docker compose up --abort-on-container-exit
    ExecStop=/usr/bin/docker compose down --timeout 40
    Restart=always
    RestartSec=15
    TimeoutStopSec=90

    [Install]
    WantedBy=multi-user.target
  UNIT
  cloud_config = {
    package_update = true
    packages       = ["docker.io", "docker-compose-v2"]
    write_files = [
      { path = "/etc/rchat/compose.yaml", permissions = "0600", content = yamlencode(local.compose) },
      { path = "/etc/rchat/Caddyfile", permissions = "0644", content = local.caddyfile },
      { path = "/etc/systemd/system/srv-rchat.mount", permissions = "0644", content = local.mount },
      { path = "/etc/systemd/system/rchat.service", permissions = "0644", content = local.service }
    ]
    runcmd = [
      ["systemctl", "daemon-reload"],
      ["systemctl", "enable", "--now", "rchat.service"]
    ]
  }
}

output "user_data" {
  value = "#cloud-config\n${yamlencode(local.cloud_config)}"
}

output "url" {
  value = local.url
}
