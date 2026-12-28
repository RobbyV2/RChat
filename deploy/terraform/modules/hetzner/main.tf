terraform {
  required_version = ">= 1.7.0"
  required_providers {
    hcloud = { source = "hetznercloud/hcloud", version = "~> 1.67" }
  }
}

variable "name" {
  type = string
}

variable "hostname" {
  type = string
}

variable "location" {
  type    = string
  default = "fsn1"
}

variable "server_type" {
  type    = string
  default = "cx33"
}

variable "image" {
  type    = string
  default = "ghcr.io/robbyv2/rchat:0.9.1"
}

variable "volume_gb" {
  type    = number
  default = 40
}

variable "relay" {
  type    = bool
  default = false
}

variable "ssh_keys" {
  description = "Names or IDs of existing SSH keys, paired with the operator CIDR list."
  type        = list(string)
  default     = []
}

variable "ssh_cidrs" {
  type    = list(string)
  default = []
  validation {
    condition     = alltrue([for cidr in var.ssh_cidrs : can(cidrhost(cidr, 0)) && !endswith(cidr, "/0")])
    error_message = "Use operator CIDRs for SSH."
  }
}

variable "object_storage" {
  description = "Optional Hetzner Object Storage bucket. Supply its credentials on the mounted volume."
  type = object({
    location = string
    bucket   = string
  })
  default = null
}

resource "hcloud_primary_ip" "site" {
  name        = var.name
  location    = var.location
  type        = "ipv4"
  auto_delete = false
}

resource "hcloud_volume" "data" {
  name              = "${var.name}-data"
  location          = var.location
  size              = var.volume_gb
  format            = "ext4"
  delete_protection = true
}

resource "hcloud_firewall" "site" {
  name = var.name
  rule {
    direction  = "in"
    protocol   = "tcp"
    port       = "443"
    source_ips = ["0.0.0.0/0"]
  }
  dynamic "rule" {
    for_each = var.relay ? toset(["3478", "49160-49415"]) : toset([])
    content {
      direction  = "in"
      protocol   = "udp"
      port       = rule.value
      source_ips = ["0.0.0.0/0"]
    }
  }
  dynamic "rule" {
    for_each = length(var.ssh_cidrs) > 0 ? [var.ssh_cidrs] : []
    content {
      direction  = "in"
      protocol   = "tcp"
      port       = "22"
      source_ips = rule.value
    }
  }
  lifecycle {
    precondition {
      condition     = (length(var.ssh_keys) > 0) == (length(var.ssh_cidrs) > 0)
      error_message = "Set ssh_keys and ssh_cidrs together or leave both empty."
    }
  }
}

module "vm" {
  source          = "../vm"
  hostname        = var.hostname
  image           = var.image
  data_device     = hcloud_volume.data.linux_device
  relay_public_ip = var.relay ? hcloud_primary_ip.site.ip_address : null
  object_storage = var.object_storage == null ? null : {
    bucket   = var.object_storage.bucket
    region   = var.object_storage.location
    endpoint = "https://${var.object_storage.location}.your-objectstorage.com"
  }
}

resource "hcloud_server" "site" {
  name         = var.name
  location     = var.location
  server_type  = var.server_type
  image        = "ubuntu-24.04"
  ssh_keys     = var.ssh_keys
  firewall_ids = [hcloud_firewall.site.id]
  user_data    = module.vm.user_data
  public_net {
    ipv4_enabled = true
    ipv4         = hcloud_primary_ip.site.id
    ipv6_enabled = false
  }
}

resource "hcloud_volume_attachment" "data" {
  volume_id = hcloud_volume.data.id
  server_id = hcloud_server.site.id
  automount = false
}

output "url" {
  value = module.vm.url
}

output "ipv4" {
  value = hcloud_primary_ip.site.ip_address
}
