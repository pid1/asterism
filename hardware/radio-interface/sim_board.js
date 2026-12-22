/* Circuit simulation of the whole analog board in ngspice, generated from page/build.js.
   Run: nix shell nixpkgs#ngspice -c node sim_board.js
   Not simulated: firmware, the digital side of the codec, radio-frequency pickup, transformer
   core saturation, breadboard contacts. The radio models are assumptions until measured. */
const { execFile } = require('child_process'), fs = require('fs'), os = require('os'), path = require('path');
const B = require('./page/build.js'), dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ptt-'));
const net = {}; for (const [n, l] of Object.entries(B.nets)) for (const p of l) net[p] = n === 'GND' ? '0' : n;
const num = s => parseFloat(s) * (/kΩ/.test(s) ? 1e3 : /µF/.test(s) ? 1e-6 : 1);
// pull: PTT pull-up (V, ohm); mic: bias (V, ohm); spk: rated audio (V RMS), DC offset, source ohms
const RADIOS = {
  'Baofeng UV-5RM Plus': { ptt: [3.3, 10e3], mic: [3.3, 2900], spk: 4, dc: 0, rs: 1 },
  'AnyTone AT-778UV': { ptt: [5, 4700], mic: [5, 2200], spk: 1, dc: 3.3, rs: 470 }
};
const MODELS = `.model DN D(IS=2.52n RS=.568 N=1.752 CJO=4p M=.4 TT=20n)
.model DLED D(IS=1e-17 N=1.4 RS=3 CJO=30p)
.model QPH NPN(BF=400 IS=1e-14 VAF=80 CJC=8p CJE=8p)
.model SW SW(VT=.5 VH=.1 RON=40 ROFF=1G)
.options reltol=.003 abstol=1n vntol=10u method=gear`;

/* o: radio, tol(kind) multiplier, bf, ctr, voh, fault {id, mode}, tran {end}, ac, src {spk, dac, cm} */
function netlist(o) {
  const r = o.radio, t = o.tol || (() => 1), L = ['* board'], f = o.fault || {}, s = o.src || {};
  for (const p of B.parts) {
    const a = k => net[p.id + '.' + k], dead = f.id === p.id && f.mode, two = (x, y, line) => { if (dead === 'short') L.push(`Rf${p.id} ${x} ${y} .1`); else if (dead !== 'open') L.push(line); };
    if (p.kind === 'res') two(a(1), a(2), `R${p.id} ${a(1)} ${a(2)} ${num(p.value) * t('R')}`);
    if (p.kind === 'cap') two(a('plus'), a('minus'), `C${p.id} ${a('plus')} ${a('minus')} ${num(p.value) * t('C')}`);
    if (p.kind === 'dio') two(a('A'), a('K'), `D${p.id} ${a('A')} ${a('K')} DN`);
    if (p.kind === 'npn') { if (dead === 'short') L.push(`Rf${p.id} ${a('C')} ${a('E')} .1`); if (dead === 'BC short') L.push(`Rf${p.id} ${a('B')} ${a('C')} .1`); if (dead !== 'open') L.push(`Q${p.id} ${a('C')} ${a('B')} ${a('E')} QN`); }
    if (p.kind === 'opto') {
      if (dead === 'LED short') L.push(`Rf1 ${a('A')} ${a('K')} .1`); else if (dead !== 'LED open') L.push(`D${p.id} ${a('A')} oa DLED`);
      L.push(`Vs oa ${a('K')} 0`, `F${p.id} ${a('E')} ob Vs ${(o.ctr || 1.5) / 400}`, `Rob ob ${a('E')} 100Meg`, `Cio ${a('A')} ${a('C')} .6p`);
      if (dead === 'output short') L.push(`Rf2 ${a('C')} ${a('E')} .1`); if (dead !== 'output open') L.push(`Q${p.id} ${a('C')} ob ${a('E')} QPH`); }
    if (p.kind === 'xfmr') { const w = (n, x, y) => { L.push(`Rd${p.id}${n} ${x} m${p.id}${n} ${dead === `${n === 1 ? 'node' : 'radio'} winding open` ? 1e9 : 100}`, `L${p.id}${n} m${p.id}${n} ${y} ${1.6 * t('L')}`); };
      const nodeFirst = !a('p1').startsWith('R_'), n = nodeFirst ? ['p1', 'p2', 's1', 's2'] : ['s1', 's2', 'p1', 'p2']; w(1, a(n[0]), a(n[1])); w(2, a(n[2]), a(n[3])); L.push(`K${p.id} L${p.id}1 L${p.id}2 .9995`, `Cw${p.id} ${a(n[0])} ${a(n[2])} 60p`);
      if (dead === 'windings touch') L.push(`Rf3 ${a(n[0])} ${a(n[2])} .1`); }
  }
  // node side: GPIO drivers that can also float, codec line stages
  const v = o.voh || 3.3, T = 1e-5, hb = o.hb || '0 0', en = o.en || '0 0', z = o.z || '0 1';
  L.push(`Vhb gh 0 PWL(${hb})`, `Ven ge 0 PWL(${en})`, `Vz gz 0 PWL(${z})`, 'Sh gh HEARTBEAT gz 0 SW', 'Se ge PTT_EN gz 0 SW',
    `Vdac d1 0 DC 0 AC ${s.dac || 0}`, 'Rlo d1 d2 320', 'Clo d2 LINE_OUT 2.2u', 'Cli LINE_IN adc 2.2u', 'Rli adc vag 29k', 'Vvag vag 0 1.65');
  // radio side, with its ground floating (or driven, for the hum test)
  L.push(s.cm ? `Vcm R_GND 0 AC ${s.cm}` : 'Rfl R_GND 0 1G', 'Cfl R_GND 0 100p', `Vpu pu R_GND ${r.ptt[0]}`, `Rpu pu R_PTT ${r.ptt[1]}`, 'Cp R_PTT R_GND 470p',
    `Vsp sp R_GND DC ${r.dc} AC ${s.spk || 0}`, `Rsp sp R_RX ${r.rs}`, `Vmb mb R_GND ${r.mic[0]}`, `Rmb mb R_MIC ${r.mic[1]}`, 'Cmi R_MIC mi .1u', 'Rmi mi R_GND 6.8k');
  L.push(MODELS, `.model QN NPN(IS=6.734f BF=${o.bf || 300} NE=1.259 ISE=6.734f IKF=66.78m VAF=74 BR=.737 RC=1 RB=10 CJC=3.6p CJE=4.5p TF=301p TR=240n)`);
  return L;
}
let seq = 0; const NG = process.env.NGSPICE || 'ngspice';
function spice(lines, analysis, vectors) {
  const id = path.join(dir, 's' + seq++);
  fs.writeFileSync(id + '.cir', lines.concat('.control', 'set wr_singlescale', analysis, `wrdata ${id}.txt ${vectors}`, 'quit', '.endc', '.end').join('\n'));
  return new Promise((ok, no) => execFile(NG, ['-b', id + '.cir'], { timeout: 60000 }, (e, out, err) => {
    if (!fs.existsSync(id + '.txt')) return no(new Error((out + err).slice(-600)));
    ok(fs.readFileSync(id + '.txt', 'utf8').trim().split('\n').map(l => l.trim().split(/\s+/).map(Number)).filter(x => !Number.isNaN(x[0]))); }));
}
async function pool(jobs, n = Math.max(2, os.cpus().length - 2)) { const out = []; let i = 0; await Promise.all(Array.from({ length: n }, async () => { while (i < jobs.length) { const k = i++; out[k] = await jobs[k](); } })); return out; }

/* ---------- PTT: idle to .1 s, keyed to .5 s, then something goes wrong ---------- */
const beat = (from, to, v, end) => { const p = ['0 0']; let hi = false; for (let t = from; t < to - 1e-6; t += .02) { p.push(`${t.toFixed(5)} ${hi ? v : 0}`, `${(t + 1e-6).toFixed(6)} ${hi ? 0 : v}`); hi = !hi; } p.push(`${to.toFixed(5)} ${hi ? v : 0}`, `${(to + 1e-6).toFixed(6)} ${end === 'high' ? v : 0}`); return p.join(' '); };
const STOPS = { 'normal unkey': v => ({ en: `0 0 .1 0 .100001 ${v} .5 ${v} .500001 0`, hb: beat(.1, .5, v, 'low') }), 'frozen, heartbeat low': v => ({ en: `0 0 .1 0 .100001 ${v}`, hb: beat(.1, .5, v, 'low') }), 'frozen, heartbeat high': v => ({ en: `0 0 .1 0 .100001 ${v}`, hb: beat(.1, .5, v, 'high') }),
  'reset, pins floating': v => ({ en: `0 0 .1 0 .100001 ${v}`, hb: beat(.1, .5, v, 'high'), z: '0 1 .5 1 .500001 0' }) };
async function ptt(o, stop) {
  const v = o.voh || 3.3, d = await spice(netlist({ ...o, ...STOPS[stop](v) }), 'tran .5m 1.8 0 .5m', 'v(R_PTT)-v(R_GND)'), up = o.radio.ptt[0];
  const val = (a, b) => d.filter(x => x[0] >= a && x[0] <= b).map(x => x[1]), after = d.filter(x => x[0] > .5 && x[1] < .8 * up);
  return { idle: Math.min(...val(.02, .099)) / up, keyed: Math.max(...val(.2, .499)), on: (d.find(x => x[0] > .1 && x[1] < .2 * up) || [NaN])[0] - .1, release: after.length ? after[after.length - 1][0] - .5 : 0 };
}
const ms = s => (s * 1e3).toFixed(0) + ' ms';
// one fixed seed per board, so every run and every design sees the same boards
const seeded = seed => { let a = seed * 2654435761 >>> 0; const rnd = () => { a = a + 0x6D2B79F5 | 0; let t = Math.imul(a ^ a >>> 15, 1 | a); t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t; return ((t ^ t >>> 14) >>> 0) / 4294967296; }; return (a, b) => a + (b - a) * rnd(); };

(async () => {
  let bad = 0; const check = (ok, text) => { if (!ok) bad++; console.log(`  ${ok ? 'pass' : 'FAIL'}  ${text}`); };
  for (const [name, radio] of Object.entries(RADIOS)) {
    console.log('\n' + name + ' (assumed model)');
    const ac = (src, vec) => spice(netlist({ radio, src }), 'ac dec 40 20 20k', vec), at = (d, f) => d.reduce((a, b) => Math.abs(b[0] - f) < Math.abs(a[0] - f) ? b : a)[1];
    const flat = d => { const g = d.filter(x => x[0] >= 300 && x[0] <= 3400).map(x => 20 * Math.log10(x[1])); return Math.max(...g) - Math.min(...g); };
    const [rx, tx, hum, xt] = await pool([() => ac({ spk: radio.spk }, 'mag(v(adc))'), () => ac({ dac: .92 }, 'mag(v(R_MIC)-v(R_GND))'), () => ac({ cm: 1 }, 'mag(v(adc)) mag(v(R_MIC)-v(R_GND))'), () => ac({ dac: .92 }, 'mag(v(adc))')]);
    check(at(rx, 1000) * 2.828 < 2.83, `receive at ${radio.spk} V RMS reaches the codec at ${at(rx, 1000).toFixed(2)} V RMS, ${(at(rx, 1000) * 2.828).toFixed(2)} V peak to peak (limit 2.83)`);
    check(flat(rx) < 3, `receive is flat within ${flat(rx).toFixed(1)} dB from 300 to 3400 Hz`);
    check(at(tx, 1000) > .008 && at(tx, 1000) < .05, `transmit gives the mic input up to ${(at(tx, 1000) * 1e3).toFixed(1)} mV RMS`);
    check(flat(tx) < 3, `transmit is flat within ${flat(tx).toFixed(1)} dB from 300 to 3400 Hz`);
    const h = hum.reduce((a, b) => Math.abs(b[0] - 60) < Math.abs(a[0] - 60) ? b : a); check(h[1] < 1e-3 && h[2] < 2e-4, `1 V of 60 Hz between the grounds leaves ${(h[1] * 1e6).toFixed(1)} µV at the codec and ${(h[2] * 1e6).toFixed(1)} µV at the mic`);
    check(at(xt, 1000) < 1e-3, `transmit audio leaks ${(at(xt, 1000) * 1e6).toFixed(2)} µV into receive`);
    const res = await pool(Object.keys(STOPS).map(k => () => ptt({ radio }, k)));
    check(res.every(r => r.idle > .95), `PTT rests at ${(res[0].idle * 100).toFixed(0)} % of its pull-up`); check(res.every(r => r.keyed < .2 * radio.ptt[0]), `keyed, PTT is pulled down to ${Math.max(...res.map(r => r.keyed)).toFixed(2)} V, ${ms(res[0].on)} after the command`);
    Object.keys(STOPS).forEach((k, i) => check(res[i].release < .5, `${k}: released after ${ms(res[i].release)}`));
  }
  const N = +process.env.RUNS || 500, mc = await pool(Array.from({ length: N }, (_, i) => { const span = seeded(i + 1), up = span(3, 5.2), rp = 10 ** span(Math.log10(4700), Math.log10(47e3)), q = {}, o = { radio: { ...RADIOS['Baofeng UV-5RM Plus'], ptt: [up, rp] }, bf: span(100, 400), ctr: 10 ** span(Math.log10(.5), Math.log10(6)), voh: span(3, 3.4), tol: k => k === 'C' ? span(.8, 1.2) : k === 'R' ? span(.99, 1.01) : span(.7, 1.3) }, st = i % 2 ? 'frozen, heartbeat high' : 'frozen, heartbeat low'; return () => ptt(o, st).then(r => ({ ...r, up, rp })); }));
  console.log(`\nTolerances: ${N} random boards and PTT inputs (4.7 to 47 kΩ pull-ups, 3 to 5.2 V)`);
  const amps = [.6, .8, 1, 1.1, 1.2, 1.4, 1.6, 1.8, 2, 2.5, 3], edge = o => pool(amps.map(m => () => ptt({ radio: { ...RADIOS['AnyTone AT-778UV'], ptt: [5, 5000 / m] }, ...o }, 'normal unkey')));
  const most = r => amps.filter((_, i) => r.slice(0, i + 1).every(x => x.keyed < 1)).pop() || 0, worst = most(await edge({ bf: 100, ctr: .5, voh: 3 })), usual = most(await edge({}));
  check(worst >= 1.1, `PTT inputs up to ${worst} mA are keyed even with the weakest parts (typical parts: at least ${usual} mA). The assumed radios need 0.33 and 1.1 mA`);
  const w = Math.max(...mc.map(r => r.release)), weak = mc.filter(r => !(r.keyed < .2 * r.up)); check(w < .5, `slowest release ${ms(w)}`); check(!weak.length, `every one keys the radio${weak.length ? `: ${weak.length} do not, the strongest pull-up at ${(Math.min(...weak.map(r => r.rp)) / 1e3).toFixed(1)} kΩ` : ''}`);

  console.log('\nOne failed part at a time');
  const F = []; for (const p of B.parts) for (const m of ({ res: ['short', 'open'], cap: ['short', 'open'], dio: ['short', 'open'], npn: ['short', 'BC short', 'open'], opto: ['LED short', 'LED open', 'output short', 'output open'], xfmr: ['node winding open', 'radio winding open', 'windings touch'] }[p.kind] || [])) F.push({ id: p.id, mode: m });
  const radio = RADIOS['Baofeng UV-5RM Plus'], fr = await pool(F.map(f => async () => { const a = await ptt({ radio, fault: f }, 'normal unkey'), l = await ptt({ radio, fault: f }, 'frozen, heartbeat low'), h = await ptt({ radio, fault: f }, 'frozen, heartbeat high'); return { f, always: a.idle < .8 || a.release > 1, stuck: Math.max(l.release, h.release), dead: !(a.keyed < .2 * radio.ptt[0]) }; }));
  const nm = x => x.map(r => `${r.f.id} ${r.f.mode}`).join(', ') || 'none', group = (t, q) => console.log(`  ${t}: ${nm(fr.filter(q))}`);
  group('Transmits with no command', r => r.always); group('Watchdog defeated: holds PTT if the firmware freezes', r => !r.always && r.stuck > 1); group('Watchdog slower than 0.5 s', r => !r.always && r.stuck > .5 && r.stuck <= 1); group('Cannot transmit (safe)', r => r.dead && !r.always); console.log(`  No effect on PTT: the other ${fr.filter(r => !r.dead && !r.always && r.stuck <= .5).length} of ${F.length} failures`);
  fs.rmSync(dir, { recursive: true }); console.log(`\n${bad} failed checks`); process.exit(bad ? 1 : 0);
})().catch(e => { console.error(e.message); process.exit(2); });
