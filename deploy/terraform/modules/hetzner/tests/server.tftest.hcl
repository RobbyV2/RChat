mock_provider "hcloud" {}

variables {
  name     = "trial"
  hostname = "chat.example.org"
}

run "https_only" {
  command = plan
  assert {
    condition = (
      length(hcloud_firewall.site.rule) == 1 &&
      one(hcloud_firewall.site.rule).port == "443" &&
      hcloud_volume.data.delete_protection &&
      !hcloud_volume_attachment.data.automount
    )
    error_message = "The default site should only expose HTTPS and retain the data volume."
  }
}

run "relay" {
  command = plan
  variables {
    relay = true
  }
  assert {
    condition     = toset([for rule in hcloud_firewall.site.rule : rule.port if rule.protocol == "udp"]) == toset(["3478", "49160-49415"])
    error_message = "Expose the same UDP ports the VM maps to the built-in relay."
  }
}

run "ssh_needs_keys" {
  command = plan
  variables {
    ssh_cidrs = ["192.0.2.1/32"]
  }
  expect_failures = [hcloud_firewall.site]
}
