"""Observe only the test container's loopback IP headers, never request bodies."""
from pathlib import Path
from socket import AF_PACKET, SOCK_DGRAM, htons, if_nameindex, socket
from struct import unpack
import ipaddress
import select
import signal

# Distinct sources identify fixture setup and approved proxy connections.
instances = {3010, 3011}
via = set()
setup = set()
running = True
packets = 0
errors = set()


def stop(*_):
    global running
    running = False


def check(header):
    global packets
    packets += 1
    if header[0] == 0x45:
        proto = header[9]
        src, dest = header[12:16], header[16:20]
    elif header[0] >> 4 == 6:
        proto = header[6]
        src, dest = header[8:24], header[24:40]
    else:
        errors.add('unexpected IP options')
        return
    if not ipaddress.ip_address(src).is_loopback or not ipaddress.ip_address(dest).is_loopback:
        errors.add('non-loopback IP')
    if proto in (1, 58):  # ICMP and ICMPv6 carry no application data.
        return
    if proto not in (6, 17):
        errors.add('unexpected transport')
        return
    origin, port = unpack('!HH', header[-4:])
    if port in (53, 5353, 3478, 3479):
        errors.add('direct DNS or STUN')
    if port in instances:
        if src == bytes([127, 0, 0, 2]):
            setup.add(port)
        elif src == bytes([127, 0, 0, 3]):
            via.add(port)
        else:
            errors.add('direct instance request')
    # The two local TURN servers are the only permitted UDP endpoints.
    if proto == 17 and not all(49100 <= p < 49228 or 49300 <= p < 49428 for p in (origin, port)):
        errors.add('unexpected UDP')


if {name for _, name in if_nameindex()} != {'lo'}:
    raise RuntimeError('The packet check requires an isolated loopback namespace')
signal.signal(signal.SIGTERM, stop)
readers = {}
for protocol, size in ((0x0800, 24), (0x86DD, 44)):
    # SOCK_DGRAM removes the link header. Truncate to IP + two ports.
    reader = socket(AF_PACKET, SOCK_DGRAM, htons(protocol))
    reader.bind(('lo', protocol))
    readers[reader] = size
Path('/dev/shm/ready').touch()
while running:
    for reader in select.select(list(readers), [], [], 0.25)[0]:
        check(reader.recv(readers[reader]))
for reader in readers:
    # SOL_PACKET / PACKET_STATISTICS. Any kernel loss invalidates the run.
    _, lost = unpack('II', reader.getsockopt(263, 6, 8))
    if lost:
        errors.add('capture dropped packets')
    reader.close()
assert setup == instances and via == instances, (setup, via)
assert not errors, sorted(errors)
print('Packet check passed for both instances and', packets, 'IP headers')
