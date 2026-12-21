// Checks the breadboard build against its schematic: node check_build.js
const B = require('./page/build.js'), up = {}, find = x => up[x] === undefined ? x : (up[x] = find(up[x]));
const join = (a, b) => { a = find(a); b = find(b); if (a !== b) up[a] = b; };
const strip = h => /^[TB]/.test(h) ? h.slice(0, 2) : ('abcde'.includes(h[0]) ? 'lo' : 'hi') + h.slice(1);
let bad = 0; const fail = m => { bad++; console.log('FAIL', m); };
const used = {}; const use = (h, who) => { if (used[h]) fail(`hole ${h} used by ${used[h]} and ${who}`); used[h] = who; const r = +h.replace(/^\D+/, ''); if (!(r >= 1 && r <= 63)) fail('row ' + h); };
const pin = {};
for (const p of B.parts) for (const [k, h] of Object.entries(p.pins)) { use(h, p.id + '.' + k); pin[p.id + '.' + k] = strip(h); }
for (const w of B.wires) { use(w[0], w[3]); use(w[1], w[3]); join(strip(w[0]), strip(w[1])); }
// module-internal joins
join(pin['ESP32.V33'], pin['ESP32.V33A']); join(pin['Codec.GND'], pin['Codec.GND2']);
const owner = {};
for (const [n, l] of Object.entries(B.nets)) { const s = new Set(l.map(x => { if (!pin[x]) fail('no pin ' + x); return find(pin[x]); })); if (s.size > 1) fail(`${n} is not joined: ${l.map(x => x + '=' + find(pin[x]))}`);
  for (const r of s) { if (owner[r]) fail(`${n} shorted to ${owner[r]}`); owner[r] = n; } }
const listed = new Set(Object.values(B.nets).flat());
for (const k in pin) if (!listed.has(k) && owner[find(pin[k])] && !['ESP32.V33A', 'Codec.GND2'].includes(k)) fail(`unlisted pin ${k} sits on ${owner[find(pin[k])]}`);
// isolation: no part except U1, T1, T2 may touch both sides
const radio = new Set(Object.keys(B.nets).filter(n => n.startsWith('R_')));
for (const p of B.parts) { const sides = new Set(Object.values(p.pins).map(h => owner[find(strip(h))]).filter(Boolean).map(n => radio.has(n))); if (sides.size > 1 && !['U1', 'T1', 'T2'].includes(p.id)) fail('isolation crossed by ' + p.id); }
console.log(`${B.parts.length} parts, ${B.wires.filter(w => !w[4]).length} jumpers, ${B.wires.filter(w => w[4]).length} short links, ${Object.keys(B.nets).length} nets, ${bad} faults`);
process.exit(bad ? 1 : 0);
