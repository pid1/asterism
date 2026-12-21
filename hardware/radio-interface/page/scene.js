/* 3D models, in millimetres, for three.js r128. SCENES.build, SCENES.sockets and SCENES.board
   each return {group, labels:[{at,text}], views:{name:[azimuth, elevation, distance, target]}}. */
const SCENES = (() => {
  const T = THREE, P = 2.54;
  const mat = (c, r = .6, m = 0) => new T.MeshStandardMaterial({color: new T.Color(c).convertSRGBToLinear(), roughness: r, metalness: m});
  const M = {white: mat(0xf4f2ec, .75), slot: mat(0x4a4a48, .9), black: mat(0x1b1d20, .55), pcb: mat(0x16202b, .5), green: mat(0x1c5a49, .5), can: mat(0xb9bcc0, .35, .7),
    gold: mat(0xd2a647, .35, .7), tin: mat(0xc9ccd0, .3, .8), tan: mat(0xd8c08e, .7), blue: mat(0x2f6fb5, .5), yellow: mat(0xe9c42f, .6), core: mat(0x54585e, .5, .4),
    glass: mat(0xc9652b, .3), cream: mat(0xe6dfcf, .6), clear: new T.MeshStandardMaterial({color: 0xdfe8ec, roughness: .2, transparent: true, opacity: .32}), stripe: mat(0xb7bcc2, .5)};
  const WIRE = {power: 0xc23a2b, gnd: 0x23262b, digital: 0x2b6cb0, ptt: 0xd98412, audio: 0x1f8a6d, rgnd: 0x7a5a3a};
  const box = (w, h, d, m, x = 0, y = 0, z = 0) => { const o = new T.Mesh(new T.BoxGeometry(w, h, d), m); o.position.set(x, y, z); o.castShadow = o.receiveShadow = true; return o; };
  const cyl = (r, h, m, x = 0, y = 0, z = 0, seg = 28) => { const o = new T.Mesh(new T.CylinderGeometry(r, r, h, seg), m); o.position.set(x, y, z); o.castShadow = true; return o; };
  const tube = (pts, r, m) => { const o = new T.Mesh(new T.TubeGeometry(new T.CatmullRomCurve3(pts.map(p => new T.Vector3(...p))), 40, r, 9), m); o.castShadow = true; return o; };
  // hole name to position: row along x, column along z (a at the front)
  const COL = {a: 5.5, b: 4.5, c: 3.5, d: 2.5, e: 1.5, f: -1.5, g: -2.5, h: -3.5, i: -4.5, j: -5.5, 'T-': -7.8, 'T+': -8.8, 'B-': 7.8, 'B+': 8.8};
  const pos = h => { const c = /^[TB]/.test(h) ? h.slice(0, 2) : h[0]; return {x: (+h.slice(c.length) - 32) * P, z: COL[c] * P}; };
  const lead = (h, y, m = M.tin) => { const p = pos(h); return cyl(.3, y + 2, m, p.x, y / 2 - 1, p.z, 8); };

  function holes(list, y) { const g = new T.InstancedMesh(new T.BoxGeometry(1.1, .1, 1.1), M.slot, list.length), m = new T.Matrix4(); list.forEach((p, i) => g.setMatrixAt(i, m.makeTranslation(p[0], y, p[1]))); return g; }
  function breadboard() {
    const g = new T.Group(); g.add(box(165, 8.5, 54.6, M.white, 0, -4.3, 0)); g.add(box(163, .12, 2.6, M.stripe, 0, 0, 0));
    const l = []; for (let r = 1; r <= 63; r++) for (const c of 'abcdefghij') l.push([(r - 32) * P, COL[c] * P]);
    for (const c of ['T-', 'T+', 'B-', 'B+']) for (let r = 2; r <= 62; r++) if (r % 6) l.push([(r - 32) * P, COL[c] * P]);
    g.add(holes(l, .01));
    const red = mat(0xc23a2b), blu = mat(0x2b6cb0);
    g.add(box(158, .1, .4, red, 0, .02, -9.5 * P), box(158, .1, .4, blu, 0, .02, -7.1 * P), box(158, .1, .4, red, 0, .02, 9.5 * P), box(158, .1, .4, blu, 0, .02, 7.1 * P)); return g;
  }
  function headerPins(n, x0, z, y0, y1) { const g = new T.Group(); g.add(box(n * P, 2.4, 2.4, M.black, x0 + (n - 1) * P / 2, y0 + 1.2, z)); for (let i = 0; i < n; i++) g.add(box(.6, y1 - y0 + 3, .6, M.gold, x0 + i * P, (y0 + y1 - 3) / 2, z)); return g; }
  // ESP32-S3-DevKitC-1: USB end at -x. Origin at row 1, trench side.
  function esp() {
    const g = new T.Group(), y = 3.4, L = 21 * P; g.add(headerPins(22, 0, -11.43, 0, 5), headerPins(22, 0, 11.43, 0, 5));
    g.add(box(62.7, 1.6, 25.4, M.pcb, L / 2 + 1, y, 0)); g.add(box(18, .9, 18, M.black, L - 5, y + 1.2, 0)); g.add(box(15.5, 2.8, 16.5, M.can, L - 7, y + 2.4, 0));
    for (let i = 0; i < 5; i++) g.add(box(.5, .12, 13, M.gold, L + 2 + i * .9 - .3, y + 1.7, 0));
    for (const z of [-6, 6]) g.add(box(7.4, 3.2, 9, M.can, 0, y + 2.4, z));
    for (const z of [-3, 3]) { g.add(box(4, 1.6, 3.4, M.black, 14, y + 1.6, z)); g.add(cyl(.9, 1, M.tin, 14, y + 2.8, z)); }
    g.add(box(5, 1.2, 5, M.black, 23, y + 1.4, 3)); g.add(box(2, 1, 2, M.cream, 20, y + 1.3, -6)); return g;
  }
  function codec() {
    const g = new T.Group(), y = 3.4, L = 13 * P; g.add(headerPins(14, 0, -7.62, 0, 5), headerPins(14, 0, 7.62, 0, 5));
    g.add(box(35.6, 1.6, 17.8, M.green, L / 2, y, 0)); g.add(box(5, 1, 5, M.black, 13, y + 1.3, -1)); g.add(box(13, 1.6, 13.5, M.can, 26.5, y + 1.6, 0)); g.add(box(4, 1.4, 4, M.black, 5, y + 1.4, 2.6));
    for (let i = 0; i < 6; i++) g.add(box(1.2, .8, .7, M.tan, 7 + i * 2, y + 1.2, 4.6)); return g;
  }
  const mid = (a, b) => ({x: (a.x + b.x) / 2, z: (a.z + b.z) / 2, d: Math.hypot(a.x - b.x, a.z - b.z), r: -Math.atan2(b.z - a.z, b.x - a.x)});
  function axial(a, b, col, kind) {
    const g = new T.Group(), A = pos(a), B = pos(b), m = mid(A, B), up = m.d < 6, len = kind === 'dio' ? 4 : 6.2, r = kind === 'dio' ? .95 : 1.15, body = new T.Group();
    body.add(new T.Mesh(new T.LatheGeometry([[0, -1], [.6, -.97], [1, -.8], [1, -.55], [.86, -.45], [.86, .45], [1, .55], [1, .8], [.6, .97], [0, 1]].map(q => new T.Vector2(q[0] * r, q[1] * len / 2)), 20), kind === 'dio' ? M.glass : M.tan)); body.children[0].castShadow = true;
    col.forEach((c, i) => body.add(cyl(r * 1.05, .55, mat(c, .5), 0, (kind === 'dio' ? -1.4 : 2 - i * 1.15), 0, 18)));
    if (up) { body.position.set(A.x, 5.2, A.z); g.add(body, lead(a, 2.5), tube([[A.x, 8.2, A.z], [m.x, 10.2, m.z], [B.x, 8, B.z], [B.x, 4, B.z], [B.x, -1, B.z]], .28, M.tin)); }
    else { body.position.set(m.x, 2.4, m.z); body.rotation.set(0, m.r, Math.PI / 2, 'YXZ'); g.add(body, tube([[A.x, -1, A.z], [A.x, 1.6, A.z], [(A.x * 3 + B.x) / 4, 2.4, (A.z * 3 + B.z) / 4], [m.x, 2.4, m.z], [(A.x + B.x * 3) / 4, 2.4, (A.z + B.z * 3) / 4], [B.x, 1.6, B.z], [B.x, -1, B.z]], .28, M.tin)); }
    return g;
  }
  function ecap(p, n) { const g = new T.Group(), A = pos(p), B = pos(n), m = mid(A, B); g.add(cyl(2.5, 10, M.black, m.x, 7, m.z)); g.add(cyl(2.3, .2, M.tin, m.x, 12.1, m.z)); const s = cyl(2.53, 9, M.stripe, m.x, 7, m.z); s.geometry = new T.CylinderGeometry(2.53, 2.53, 9, 12, 1, true, Math.atan2(B.x - A.x, B.z - A.z) - .4, .8); g.add(s, lead(p, 2.4), lead(n, 2.4)); return g; }
  function xfmr(x, z = 0) { const g = new T.Group(); g.add(box(14, 11.5, 4.2, M.core, 0, 7, 0)); g.add(box(9.4, 8.6, 11, M.yellow, 0, 7, 0)); g.add(box(10, 1.4, 12.4, M.black, 0, 1.9, 0)); g.position.set(x, 0, z); return g; }
  function npn(p) { const g = new T.Group(), b = pos(p.B), s = new T.Mesh(new T.CylinderGeometry(2.3, 2.3, 4.6, 24, 1, false, Math.PI / 2 * -1 - .6 + Math.PI / 2 + Math.PI / 2, Math.PI + 1.2), M.black); s.position.set(b.x, 6.4, b.z); s.castShadow = true; g.add(s, box(4, 4.6, .3, M.black, b.x, 6.4, b.z + 1.2)); for (const k in p) g.add(lead(p[k], 4.2)); return g; }
  function opto(p) { const g = new T.Group(), x = (pos(p.A).x + pos(p.K).x) / 2; g.add(box(4.7, 3.4, 6.4, M.black, x, 2.7, 0), cyl(.45, .1, M.stripe, x - 1.4, 4.45, 2.2)); for (const k in p) { const q = pos(p[k]); g.add(box(1.1, .3, 1.4, M.tin, q.x, 2.6, q.z * .86), box(.6, 3.6, .3, M.tin, q.x, .8, q.z)); } return g; }
  function trim(p) { const g = new T.Group(), q = pos(p.w); g.add(box(6.8, 5, 6.6, M.blue, q.x, 3.2, q.z - .6), cyl(2.4, .8, M.cream, q.x, 6, q.z - .6), box(3.6, .3, .7, M.slot, q.x, 6.45, q.z - .6)); return g; }

  function build() {
    const g = new T.Group(), labels = []; g.add(breadboard()); const tag = (id, x, y, z) => labels.push({at: [x, y, z], text: id});
    for (const p of BUILD.parts) { const q = p.pins, k = Object.values(q);
      if (p.kind === 'esp') { const o = esp(); o.position.set(pos('h1').x, 0, 1 * P); g.add(o); tag('ESP32-S3 board', pos('h9').x, 9, 0); }
      else if (p.kind === 'codec') { const o = codec(); o.position.set(pos('c27').x, 0, .5 * P); g.add(o); tag('Codec board', pos('h33').x, 8, 0);
        g.add(tube([[pos('g31').x, 5, -2 * P], [pos('h37').x, 15, -4 * P], [pos('h43').x, 7, pos('h43').z], [pos('h43').x, -1, pos('h43').z]], .55, mat(WIRE.audio)), tube([[pos('g30').x, 5, -1.4 * P], [pos('h37').x, 19, -3 * P], [pos('h45').x, 7, pos('h45').z], [pos('h45').x, -1, pos('h45').z]], .55, mat(WIRE.audio))); }
      else if (p.kind === 'res') { g.add(axial(k[0], k[1], [0x7a3f1d, 0x222222, 0xb3261e, 0xd2a647])); }
      else if (p.kind === 'dio') g.add(axial(q.K, q.A, [0x151515], 'dio'));
      else if (p.kind === 'cap') { g.add(ecap(q.plus, q.minus)); }
      else if (p.kind === 'xfmr') { const x = (pos(k[0]).x + pos(k[1]).x) / 2; g.add(xfmr(x)); k.forEach(h => g.add(lead(h, 2))); tag(p.id === 'T1' ? 'Receive transformer' : 'Transmit transformer', x, 13, 0); }
      else if (p.kind === 'npn') g.add(npn(q));
      else if (p.kind === 'opto') { g.add(opto(q)); tag('Optocoupler', pos('e50').x + 1, 5, 0); }
      else if (p.kind === 'trim') { g.add(trim(q)); tag(p.id === 'RV1' ? 'Receive level' : 'Transmit level', pos(q.w).x, 7, pos(q.w).z); }
      else if (p.kind === 'cable') { const c = {PTT: 0xd98412, GND: 0x7a5a3a, RX: 0x2b6cb0, MIC: 0x1f8a6d}; let i = 0; for (const n in q) { const a = pos(q[n]); g.add(tube([[a.x, -1, a.z], [a.x, 6, a.z], [a.x + 6, 13, a.z - 12], [92, 9 + i * .4, -34 + i * 2], [112, 6, -34 + i * 2]], .7, mat(c[n]))); i++; } tag('To the radio', 100, 9, -31); } }
    tag('Heartbeat circuit', pos('c45').x, 13, pos('a45').z - 4);
    const wm = {}; let n = 0; for (const [a, b, kind, , link] of BUILD.wires) { const A = pos(a), B = pos(b), m = mid(A, B), h = link ? 1.4 : 6 + Math.min(16, m.d * .2) + (n++ % 4) * 1.2; wm[kind] = wm[kind] || mat(WIRE[kind], .55);
      g.add(tube([[A.x, -1, A.z], [A.x, h * .55, A.z], [(A.x * 3 + B.x) / 4, h, (A.z * 3 + B.z) / 4], [(A.x + B.x * 3) / 4, h, (A.z + B.z * 3) / 4], [B.x, h * .55, B.z], [B.x, -1, B.z]], link ? .3 : .6, link ? M.tin : wm[kind])); }
    return {group: g, labels, views: {'Whole build': [-.22, .85, 222, [4, 0, -3]], 'PTT and audio': [.3, .85, 112, [50, 2, -2]], 'ESP32 and codec': [-.3, .9, 150, [-32, 0, -2]], 'From above': [0, 1.55, 226, [6, 0, -3]]}};
  }

  // Radio sockets: the AT-778UV's 8-pin modular jack and a K1 plug pair.
  const JACK = [[8, 'Keypad data', 0x8a9099], [7, '+5 V, keep clear', 0xc23a2b], [6, 'Down button', 0x8a9099], [5, 'Up button and receive audio', 0x2b6cb0], [4, 'Mic ground', 0x7a5a3a], [3, 'Mic', 0x1f8a6d], [2, 'PTT', 0xd98412], [1, 'Ground', 0x7a5a3a]];
  const PLUG = {'2.5 mm': [['Speaker', 0x2b6cb0], ['Data, not used', 0x8a9099], ['Ground', 0x7a5a3a]], '3.5 mm': [['Varies, not used', 0x8a9099], ['Mic', 0x1f8a6d], ['PTT, not ground', 0xd98412]]};
  function sockets() {
    const g = new T.Group(), labels = [], j = new T.Group();
    j.add(box(17, 2, 16, M.black, 0, 14, 0), box(17, 2, 16, M.black, 0, 0, 0), box(2, 14, 16, M.black, -7.5, 7, 0), box(2, 14, 16, M.black, 7.5, 7, 0), box(17, 16, 1.6, M.black, 0, 7, -8));
    j.add(box(3.2, 3.4, 15.6, M.black, -4.9, 2.4, 0), box(3.2, 3.4, 15.6, M.black, 4.9, 2.4, 0));
    JACK.forEach(([n, t, c], i) => { const x = -4.445 + i * 1.27; j.add(tube([[x, 12.6, 6.6], [x, 12.2, 3], [x, 9.6, -3], [x, 9, -6]], .36, mat(c, .35, .3))); labels.push({at: [-24 + x, 13.1, 6.6], text: String(n), small: 1}); });
    j.position.x = -24; g.add(j); labels.push({at: [-24, 19, 4], text: 'AT-778UV mic socket, seen from the front'});
    const plug = (name, x, r, L) => { const q = new T.Group(), s = PLUG[name], m = i => mat(s[i][1], .3, .45); q.add(cyl(r, L * .45, m(2), 0, L * .225, 0), cyl(r * 1.01, .7, M.black, 0, L * .45 + .35, 0), cyl(r, L * .2, m(1), 0, L * .55 + .7, 0), cyl(r * 1.01, .7, M.black, 0, L * .65 + 1.05, 0), cyl(r * .72, L * .12, m(0), 0, L * .71 + 1.4, 0));
      const tip = new T.Mesh(new T.SphereGeometry(r, 24, 16), m(0)); tip.position.y = L * .8 + 1.6; tip.scale.y = 1.35; q.add(tip); q.position.x = x; g.add(q);
      [[2, L * .22], [1, L * .57], [0, L * .82]].forEach(([i, y]) => labels.push({at: [x + (name === '2.5 mm' ? -r : r), y + 1, 0], text: s[i][0], side: name === '2.5 mm' ? -1 : 1})); labels.push({at: [x, L + 4, 0], text: name}); };
    plug('2.5 mm', 18, 1.25, 11); plug('3.5 mm', 29, 1.75, 14); g.add(box(20, 8, 9, M.black, 23.5, -4, 0));
    return {group: g, labels, views: {'Both': [0, .14, 88, [2, 6, 0]], 'Mic socket': [0, .1, 56, [-24, 8, 0]], 'K1 plug': [0, .12, 52, [23.5, 5, 0]]}};
  }

  // Concept only: the breadboard's own modules on a carrier board.
  function board() {
    const g = new T.Group(), labels = [], lift = new T.Group(), tag = (t, x, y, z, l) => labels.push({at: [x, y, z], text: t, lift: l}); g.add(box(100, 1.6, 62, M.green, 0, 0, 0));
    for (const x of [-46, 46]) for (const z of [-27, 27]) g.add(cyl(2.6, 1.7, M.gold, x, 0, z), cyl(1.6, 1.8, M.slot, x, 0, z));
    g.add(box(.8, .1, 58, M.white, 21, .85, 0)); // isolation line
    const sock = (n, x, z) => { g.add(box(n * P, 8.5, 2.5, M.black, x + (n - 1) * P / 2, 5, z)); };
    sock(22, -42, -25); sock(22, -42, -2.14); sock(14, -40, 8); sock(14, -40, 23.24);
    const e = esp(); e.position.set(-42, 9, -13.57); const c = codec(); c.position.set(-40, 9, 15.62); lift.add(e, c); g.add(lift); tag('ESP32-S3 board', -20, 18, -13, 1); tag('Codec board', -24, 17, 15, 1);
    const a = xfmr(21, -14), b = xfmr(21, 2); a.rotation.y = b.rotation.y = Math.PI / 2; g.add(a, b); tag('Transformers', 21, 14, -14);
    const o = new T.Group(); o.add(box(6.4, 3.4, 4.7, M.black, 21, 2.7, 17)); g.add(o); tag('Optocoupler', 21, 5, 17);
    for (const [x, z] of [[2, 14], [8, 14], [2, 21], [30, -18], [30, 2]]) g.add(cyl(2.5, 9, M.black, x, 5.5, z), cyl(2.3, .2, M.tin, x, 10.1, z));
    for (const z of [-20, -12]) g.add(box(6.8, 5, 6.6, M.blue, 12, 3.4, z), cyl(2.4, .8, M.cream, 12, 6.2, z));
    for (let i = 0; i < 5; i++) { const r = cyl(1.15, 6.2, M.tan, 14, 2, 8 + i * 4); r.rotation.z = Math.PI / 2; g.add(r); }
    const q = cyl(2.3, 4.6, M.black, 8, 5, 21); g.add(q);
    g.add(box(15.5, 13.5, 16, M.can, 42, 7.5, 0)); g.add(box(1, 8, 11.5, M.slot, 49.9, 7.5, 0)); tag('One radio cable socket', 44, 15, 0);
    tag('Isolation line', 21, 1, 27);
    return {group: g, labels, lift, views: {'Assembled': [-.35, .75, 160, [0, 5, 0]], 'Radio side': [.9, .6, 145, [18, 4, 0]], 'From above': [0, 1.55, 175, [0, 0, 0]]}};
  }
  return {build, sockets, board, JACK, PLUG};
})();

/* Viewer: draws only when something changes. Drag to turn, pinch or the buttons to zoom. */
function viewer(host, model, bg) {
  const T = THREE, m = SCENES[model](), r = new T.WebGLRenderer({antialias: true, preserveDrawingBuffer: true}); r.setPixelRatio(Math.min(2, devicePixelRatio || 1)); r.setClearColor(bg || 0xdedbd4); r.outputEncoding = T.sRGBEncoding; r.shadowMap.enabled = true; r.shadowMap.type = T.PCFSoftShadowMap; r.toneMapping = T.ACESFilmicToneMapping; r.toneMappingExposure = 1.12;
  const s = new T.Scene(), cam = new T.PerspectiveCamera(32, 1, 1, 900); s.add(m.group, new T.HemisphereLight(0xffffff, 0xb8b2a6, .95)); const sun = new T.DirectionalLight(0xfff4e2, 1.5); sun.position.set(-60, 120, 70); sun.castShadow = true; sun.shadow.mapSize.set(2048, 2048); Object.assign(sun.shadow.camera, {left: -120, right: 120, top: 90, bottom: -90, far: 320}); sun.shadow.bias = -.0006; s.add(sun); const fill = new T.DirectionalLight(0xdfe9ff, .45); fill.position.set(80, 50, -60); s.add(fill);
  const floor = new T.Mesh(new T.PlaneGeometry(600, 600), new T.ShadowMaterial({opacity: .16})); floor.rotation.x = -Math.PI / 2; floor.position.y = model === 'build' ? -8.7 : model === 'board' ? -4 : -8; floor.receiveShadow = true; s.add(floor);
  const cv = r.domElement; cv.tabIndex = 0; cv.setAttribute('role', 'img'); cv.setAttribute('aria-label', host.dataset.alt || ''); host.append(cv); const box = document.createElement('div'); box.className = 'tags'; host.append(box);
  const tags = m.labels.map(l => { const d = document.createElement('span'); d.textContent = l.text; if (l.small) d.className = 'small'; if (l.side) d.dataset.side = l.side; box.append(d); return d; });
  let st, wait = 0, show = true; const v3 = new T.Vector3();
  const go = n => { const v = m.views[n]; st = {az: v[0], el: v[1], d: v[2], t: v[3].slice(), n}; ask(); };
  function draw() { wait = 0; const w = host.clientWidth, h = host.clientHeight; if (!w || !h) return; r.setSize(w, h); cam.aspect = w / h; const d = st.d * Math.max(1, 1.62 / cam.aspect), c = Math.cos(st.el); cam.position.set(st.t[0] + d * c * Math.sin(st.az), st.t[1] + d * Math.sin(st.el), st.t[2] + d * c * Math.cos(st.az)); cam.lookAt(...st.t); cam.updateProjectionMatrix(); r.render(s, cam);
    const kept = []; m.labels.forEach((l, i) => { v3.set(...l.at); if (l.lift && m.lift) v3.y += m.lift.position.y; v3.project(cam); const x = (v3.x + 1) / 2 * w, y = (1 - v3.y) / 2 * h, e = tags[i], W = e.offsetWidth || 60, H = e.offsetHeight || 20; let L = l.side ? (l.side < 0 ? x - W - 8 : x + 8) : x - W / 2, Y = l.side ? y - H / 2 : y - H - 3; const g = l.small ? 4 : 0, hit = kept.some(k => L + g < k[2] && L + W - g > k[0] && Y < k[3] && Y + H > k[1]), off = L < 2 || Y < 2 || L + W > w - 2 || Y + H > h - 2; const ok = show && !hit && !off; e.style.visibility = ok ? 'visible' : 'hidden'; e.style.transform = `translate(${L}px,${Y}px)`; if (ok) kept.push([L, Y, L + W, Y + H]); }); }
  const ask = () => { if (!wait) wait = requestAnimationFrame(draw); };
  const zoom = f => { st.d = Math.min(420, Math.max(22, st.d * f)); ask(); }, turn = (a, b) => { st.az += a; st.el = Math.min(1.55, Math.max(.05, st.el + b)); ask(); };
  const pt = new Map(); let gap = 0;
  cv.addEventListener('pointerdown', e => { pt.set(e.pointerId, [e.clientX, e.clientY]); cv.setPointerCapture(e.pointerId); gap = 0; });
  cv.addEventListener('pointermove', e => { const o = pt.get(e.pointerId); if (!o) return; if (pt.size === 1) turn(-(e.clientX - o[0]) * .008, (e.clientY - o[1]) * .006); pt.set(e.pointerId, [e.clientX, e.clientY]); if (pt.size === 2) { const [a, b] = [...pt.values()], g = Math.hypot(a[0] - b[0], a[1] - b[1]); if (gap) zoom(gap / g); gap = g; } });
  for (const n of ['pointerup', 'pointercancel']) cv.addEventListener(n, e => { pt.delete(e.pointerId); gap = 0; });
  cv.addEventListener('wheel', e => { if (!e.ctrlKey && !e.metaKey) return; e.preventDefault(); zoom(Math.exp(e.deltaY * .01)); }, {passive: false});
  cv.addEventListener('keydown', e => { const k = {ArrowLeft: [-.15, 0], ArrowRight: [.15, 0], ArrowUp: [0, .1], ArrowDown: [0, -.1]}[e.key]; if (k) { e.preventDefault(); turn(...k); } else if (e.key === '+' || e.key === '=') zoom(.85); else if (e.key === '-') zoom(1.18); });
  const ro = new ResizeObserver(ask); ro.observe(host); go(Object.keys(m.views)[0]);
  return {go, zoom, views: Object.keys(m.views), labels: v => { show = v; ask(); }, lift: v => { if (m.lift) { m.lift.position.y = v ? 26 : 0; ask(); } }};
}
