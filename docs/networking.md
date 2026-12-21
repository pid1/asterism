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

Without a port forward the node runs **outbound only**, and that is a fine
way to run it:

- The node registers and shows as online.
- It can link **out** to other nodes, including a
  [startup link](configuration.md#the-startup-link) it keeps up by itself.
- Clients on your own LAN can connect to it.

Other nodes and apps on the internet cannot connect **in** until the port is
forwarded.

## Automatic port forwarding

Optional and **off by default**, because it changes your router's settings:
set `port_mapping = "true"` (with `provision`, or *Automatic port
forwarding* in the web UI) and the board asks the router to forward its
IAX2 port, trying PCP, then NAT-PMP, then UPnP IGD.

- It asks only your default gateway, and only for the board's own UDP port
  to the board's own address, with the same port number outside.
- Every forward expires (2 hours) and the board renews it every hour, so a
  board that is unplugged leaves nothing permanent behind. Routers that only
  allow permanent UPnP forwards are reported, not used.
- On a clean restart (settings saved, an update, *Restart* in the web UI)
  the board deletes its forward first, waiting at most 2 seconds. After a
  crash or a power cut, the forward expires by itself.
- If another device already holds the port, or the router offers only a
  different outside port, the status says the external port is taken:
  forward it by hand.
- If the router's own outside address is private or in 100.64.0.0/10, the
  status says the router is behind another NAT: the forward can not make
  the node reachable (carrier-grade NAT); run outbound only.
- A router that speaks none of the three is detected after about 2.5
  minutes; the board tries again every 30 minutes.
- When the board's address or gateway changes, it starts over.

Built into every board's firmware except the MagTag's (its 4 MB flash has
no room; build it with `--features port-mapping` and check the size). On a
MagTag the setting logs that the build has no port mapping.

The web UI's status page shows a **Port forwarding** row (and
`/status.json` a `port_mapping` field) while it is on.

**Tested** against simulated PCP, NAT-PMP and UPnP servers (host tests),
and on one real router with UPnP (2026-12-19): an E290 mapped its port and
showed it on the status page; with the port already forwarded by hand, the
router refused and the status said the external port was taken; PCP and
NAT-PMP went unanswered and the board fell back to UPnP after about 2.5
minutes. Not yet tried on a router that speaks PCP or NAT-PMP, or on a
second router.

## Is the node reachable?

The web UI's status page has a **From the internet** row (and
`/status.json` a `reachability` field). The node compares the address and
port the AllStarLink registration server saw with its own, and counts calls
that arrive from internet addresses:

| Shows | `reachability` | Means |
|---|---|---|
| Reachable | `confirmed` | A call from an internet address has reached the node since it started: the port forward works |
| Public address | `public` | The server saw the board's own address: nothing to forward |
| Not confirmed yet | `behind-nat` | Behind a router that kept the port. Inbound works only if the port is forwarded; no call from outside has shown it yet. Carrier-grade NAT can look like this too (a phone hotspot did) |
| Probably not reachable | `port-changed` | The server saw another port: your router, or your provider's carrier-grade NAT, rewrites ports. Forward the port; behind carrier-grade NAT inbound can not work |

`behind-nat` turns into `confirmed` with the first inbound call, so a
forwarded node that nobody has called yet still says *Not confirmed yet*.
Outbound links work in every case.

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
cannot work. Outbound links do: a Nanit on a phone's hotspot registered and
kept a listen-only startup link up, and relinked by itself after the hotspot
was switched off and on (2026-12-19). After the public address changes, the
far node may refuse the link for a minute or two, until it has the new
address; the startup link keeps retrying.

## Wi-Fi

2.4 GHz only. Power saving is off on the board; if audio is choppy, look at
signal strength first.
