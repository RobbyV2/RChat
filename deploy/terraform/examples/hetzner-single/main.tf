terraform {
  required_version = ">= 1.7.0"
  required_providers {
    hcloud = { source = "hetznercloud/hcloud", version = "~> 1.67" }
  }
}

variable "site" {
  type = object({
    name      = string
    hostname  = string
    location  = optional(string, "fsn1")
    relay     = optional(bool, false)
    ssh_keys  = optional(list(string), [])
    ssh_cidrs = optional(list(string), [])
  })
}

module "chat" {
  source    = "../../modules/hetzner"
  name      = var.site.name
  hostname  = var.site.hostname
  location  = var.site.location
  relay     = var.site.relay
  ssh_keys  = var.site.ssh_keys
  ssh_cidrs = var.site.ssh_cidrs
}

output "url" {
  value = module.chat.url
}

output "ipv4" {
  value = module.chat.ipv4
}
