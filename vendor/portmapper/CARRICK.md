# portmapper 0.20.2, with a fix from Carrick

A copy of `portmapper` 0.20.2 from crates.io (MIT OR Apache-2.0, by n0 / iroh),
without its examples. What changed:

- `src/upnp.rs`, `search_gateway`: looks for the UPnP router by asking it
  directly first (a unicast M-SEARCH to the default gateway) and, if it does not
  answer, with the usual multicast, but sent from the local address that faces
  the router.
- `src/lib.rs` and `src/mapping.rs`: hand it the gateway address, which the
  library already knew for PCP and NAT-PMP, and log (at `debug`) why UPnP
  failed when it does.

Why: the original search was only a multicast from `0.0.0.0`. On a Windows
computer with a home router, Windows sent it through a virtual Wi-Fi adapter
that was not connected, and even through the right adapter the multicast
almost never got an answer. The unicast to the router answered in 63 ms every
time.

Remove this copy, and the `[patch.crates-io]` entry in the workspace
`Cargo.toml`, once iroh ships a portmapper that does this.
