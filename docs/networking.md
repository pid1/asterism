# Networking

Short on purpose. The node needs one thing from your network.

## Port forwarding

Forward **one UDP port** (default 4569) from your router to the board, and
set the same port on the node's server record in the AllStarLink portal.
Forward nothing else. If you run two nodes behind one router, give each its
own port.

Give the board a **DHCP reservation** in your router too, so it always gets
the same local address: a forward points at an address, and if the router
hands the board a new one the forward stops reaching it (the board logs
`Wi-Fi: address changed`).

**Never forward the web UI** (TCP port 80 on the board). It is for your
local network only: it refuses requests from public addresses, but it is
plain HTTP behind a password, and there is no reason to put it on the
internet. To manage the node from elsewhere, use a VPN into your network.

## What works without a port forward

- The node registers and shows as online.
- It can link **out** to other nodes.
- Clients on your own LAN can connect to it.

Other nodes and apps on the internet cannot connect **in** until the port is
forwarded.

## Two of your own nodes behind one router

List each node in the other's
[static node table](configuration.md#the-static-node-table) so they link
directly on the LAN. Without that, links go through your public address and
need a router that supports NAT loopback (many do, some don't); the
[same-NAT rule](configuration.md#same-nat) (on by default) then lets the
inbound side accept them.

## Carrier-grade NAT

If your provider puts you behind carrier-grade NAT (common on cellular and
some fibre), you have no public address to forward, so inbound connections
cannot work. Outbound links are expected to work but have not been tested
behind one.

## Wi-Fi

2.4 GHz only. Power saving is off on the board; if audio is choppy, look at
signal strength first.
