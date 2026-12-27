# Single machine

Pass a DNS `hostname` and a stable `data_device` path for a preformatted ext4 disk. Supply `user_data` to an Ubuntu 24.04 cloud-init host and allow inbound TCP 443. Caddy terminates HTTPS. The systemd unit waits for the disk and starts Compose with SQLite in `/srv/rchat/data`. Back up that directory and protect its key file separately.

For the relay, set `relay_public_ip` and forward UDP 3478 and 49160–49415. For an optional S3 store, set `object_storage` and supply `S3_ACCESS_KEY` and `S3_SECRET_KEY` in a root-owned mode 0600 file named `/srv/rchat/storage.env` on the volume. Start `rchat.service` after the file is in place. Cloud-init runs at first boot. Review replacement plans before changing user data.
