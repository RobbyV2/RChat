# Matches the Ubuntu runner building the smoke app and server.
FROM ubuntu:24.04@sha256:b70dd3c4c01054b2d52f59986b17a9b070612a0a8eee1bc8a8dde885bd120e18
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    ca-certificates dbus-x11 fonts-dejavu-core gstreamer1.0-plugins-bad \
    libwebkit2gtk-4.1-0 python3 xauth xvfb \
    && rm -rf /var/lib/apt/lists/*
USER ubuntu
WORKDIR /home/ubuntu
