# Radio interface build kit

*Planned* hardware for [#33](https://github.com/pid1/asterism/issues/33): nothing
here has been built. See [docs/radio-interface.md](../../docs/radio-interface.md).

| File | What it is |
|---|---|
| `page/build.js` | The breadboard build: parts, holes, wires and the nets they must form |
| `check_build.js` | Checks the holes and wires against the nets, and the isolation: `node check_build.js` |
| `sim_board.js` | Simulates the whole analog board in ngspice, with tolerances and part failures (under a minute): `nix shell nixpkgs#ngspice -c node sim_board.js` |
| `sim_watchdog.py` | Simulates the PTT heartbeat circuit at worst-case tolerances (a few seconds): `python3 sim_watchdog.py` |
| `page/scene.js`, `page/page.js` | 3D models and page behaviour |
| `make_page.js` | Writes `page/index.html`; takes the path of the page template as its argument |
