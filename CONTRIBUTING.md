# Contributing

Thanks for helping with Asterism. This page covers how to pick up work, what
to run before a pull request, and the few rules that are not negotiable.

## Picking up an issue

The roadmap lives in [GitHub issues](https://github.com/pid1/asterism/issues).

- **`status: open for contributions`**: nobody is on it. Comment on the
  issue before you start, so work isn't duplicated.
- **`status: in progress`**: the maintainer is working on it. Ask before
  opening a competing pull request.
- **`good first issue`**: small and self-contained: a docs page, a single
  conformance scenario with the scripted peer, a codec with test vectors.
- **`needs: hardware`** and **`needs: design`**: the work needs a board to
  verify on, or questions settled in the issue before code.
- **`v0`**, **`v1`**, **`v2`**, **`later`**: roughly in that order.

For something not on the list, open an issue first.

## Before you open a pull request

Set up the environment as described in [Development](docs/development.md),
then run inside `devenv shell`:

```sh
check                   # fmt + clippy -D warnings
tests                   # cargo test, host workspace
conformance             # harness self-tests (add `scenarios` and a DUT for more)
build-firmware e290     # when you touched firmware/ or anything it links
build-firmware generic  # likewise
check-firmware          # likewise
```

CI runs the same scripts. A change to protocol behaviour adds or updates a
scenario in [docs/conformance.md](docs/conformance.md). Fill in the pull
request template, and say honestly what you ran, what failed, and whether it
ran on real hardware.

## Rules

- **Clean room.** Asterism is written from RFC 5456, the IANA IAX registry,
  public AllStarLink documentation and packet captures. Never read, copy or
  paste source code from Asterisk, app_rpt or any other IAX2 implementation,
  and don't paste it into an issue or pull request either. Behaviour is
  learned by observing the ASL3 reference peer in `reference/asl3`.
- **Never test against other people's nodes.** Live and hardware tests use
  only nodes you own, with `link_allowlist` set to them. Never link to,
  connect to or key up anyone else's node, and never point the conformance
  harness at a public node. Use the ASL3 reference peer and the scripted peer
  for everything else.
- **Official AllStarLink services only.** Asterism uses official AllStarLink
  registration and node numbers. It is not a parallel directory or
  registration system.
- **Core fails closed.** With no auth plugin the node accepts no inbound
  connections. Don't weaken that, not even for testing.
- **No secrets, no real identities.** Never commit or log passwords, keys,
  passphrases or secrets files. Docs, tests and examples use node number
  `123456`, `example-network` for SSIDs and obviously fake keys; no real
  callsigns, node numbers or locations.

## AI-assisted contributions

Contributions written with AI tools are welcome, on the same terms as any
other: you understand every line, you have run the checks above, and you
have tested it, on hardware where the change needs it. Say which tool helped
with a trailer in the commit message:

```text
Assisted-by: <tool and model>
```

AI tools working in this repository should read [AGENTS.md](AGENTS.md) first.

## License

By contributing you agree that your work is released under the
[BSD 3-Clause license](LICENSE).
