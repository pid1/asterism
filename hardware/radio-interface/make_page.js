// Writes page/index.html from the checked build and the parts list: node make_page.js TEMPLATE.html
const fs = require('fs'), path = require('path'), B = require('./page/build.js');
const tpl = fs.readFileSync(process.argv[2], 'utf8'), css = tpl.match(/<style>([\s\S]*?)<\/style>/)[1], logo = tpl.match(/<svg aria-hidden[\s\S]*?<\/svg>/)[0];
const esc = s => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');

/* ---------- parts, checked at each seller's page on 2026-12-22 ---------- */
const TK = 'https://tinkersphere.com/', SF = 'https://www.sparkfun.com/';
const PARTS = [
  ['mic', 'Baofeng two-pin speaker mic', 1, 2.99, 'Radio Gear Outlet', 'https://www.radiogearoutlet.com/product/original-baofeng-shoulder-speaker-mic-k-plug/', 'Stock not shown', 'Its cable and molded K1 plug become the Baofeng cable', 1],
  ['xfmr', '600:600 Ω audio transformer', 2, 3.99, 'Tinkersphere', TK + 'audio/4126-mini-audio-isolation-transformer-600-ohm-yellow.html', '3 in stock', 'Audio isolation, one each way', 1],
  ['res', 'Resistor pack, 300 pieces', 1, 3.99, 'Tinkersphere', TK + 'resistors/2988-metal-film-resistor-pack-300pc-14w-1.html', '9 in stock', 'Holds all seven values the build and the tests use', 1],
  ['hdr', 'Pin header, 40 pins', 1, 1.49, 'Tinkersphere', TK + 'perfboarding-soldering/247-break-away-male-header-pins-row-of-40.html', '169 in stock', '28 for the codec, 8 for the two cables', 1],
  ['codec', 'SGTL5000 codec board (Teensy 4 Audio Shield)', 1, 9.80, 'SparkFun', SF + 'teensy-4-audio-shield-rev-d.html', 'In stock', 'Line in and line out for the ESP32', 2],
  ['bb', 'Breadboard, 830 points', 1, 6.25, 'SparkFun', SF + 'breadboard-self-adhesive-white.html', 'In stock', 'Skip it if you have a full-size one', 2],
  ['jump', 'Jumper wires, 20 male to male', 1, 2.95, 'SparkFun', SF + 'jumper-wires-connected-6-m-m-20-pack.html', 'In stock', 'The build uses 15', 2],
  ['cap', '10 µF 25 V capacitor', 4, .55, 'SparkFun', SF + 'electrolytic-decoupling-capacitors-10uf-25v.html', 'In stock', 'Two in the watchdog, two in the audio path', 2],
  ['opto', 'HCPL-817 optocoupler', 1, .50, 'SparkFun', SF + 'optoisolator-1-channel-hcpl-817.html', 'In stock', 'Isolated PTT switch', 2],
  ['npn', '2N3904 transistor', 1, .55, 'SparkFun', SF + 'transistor-npn-60v-200ma-2n3904.html', 'In stock', 'Heartbeat switch', 2],
  ['dio', '1N4148 diode', 2, .25, 'SparkFun', SF + 'diode-small-signal-1n4148.html', 'In stock', 'Heartbeat rectifier', 2],
  ['esp', 'ESP32-S3-DevKitC-1 N16R8, headers fitted', 1, 10.99, 'ShillehTek', 'https://shillehtek.com/products/esp32-s3-devkitc-1-presoldered-headers', '100+ in stock', 'The memory Asterism’s generic release build needs', 2]
];
const money = n => '$' + n.toFixed(2), sum = f => PARTS.filter(f).reduce((a, p) => a + Math.round(p[2] * p[3] * 100), 0) / 100;
const total = sum(() => 1), first = sum(p => p[8] === 1), second = sum(p => p[8] === 2);
const partRows = n => PARTS.filter(p => p[8] === n).map(p => `<tr data-part="${p[0]}" data-cost="${(p[2] * p[3]).toFixed(2)}"><td><strong>${esc(p[1])}</strong><span class="sub">${esc(p[7])}</span></td><td class="num">${p[2]}</td><td class="num">${money(p[2] * p[3])}</td><td><a href="${p[5]}" target="_blank" rel="noopener">${p[4]}</a><span class="sub">${p[6]}</span></td><td><label class="have"><input type="checkbox" id="have-${p[0]}" data-key="have-${p[0]}"><span>Have it</span></label></td></tr>`).join('\n');

/* ---------- tests ---------- */
const TESTS = {
A: [
  ['A1', 'Cable not in the radio. Check continuity from each plug contact to its cut wire. Hold the plug with the contacts up, clip down and cable toward you: the first wire is on the left.', 'Orange/white, orange, green/white, blue, blue/white, green, brown/white, brown'],
  ['A2', 'Radio off, power lead unplugged, cable in the mic socket. Measure ohms from brown to the outside of the antenna socket.', 'Under 1 Ω'],
  ['A3', 'Same setup. Measure ohms from blue/white to brown.', 'Close to 0 Ω'],
  ['A4', 'Dummy load on. Set channel menu 3 to LO and channel menu 13 (TX OFF) to OFF. Press PTT on the hand microphone.', 'A beep and no transmit. Stop if it transmits'],
  ['A5', 'Radio off, swap the microphone for your cut cable, radio on. Black probe on brown. Measure DC volts on each other wire.', 'Orange about 5 V. Write down all seven'],
  ['A6', 'Join brown/white to brown through a 1 kΩ resistor.', 'The same beep as A4'],
  ['A7', 'Measure DC volts across that resistor while it is joined.', 'Volts equals milliamps, because it is 1 kΩ'],
  ['A8', 'Set function menu 16 to HAND and open the squelch for steady noise. Measure AC volts from blue to brown at low, normal and full volume.', 'A reading that follows the volume'],
  ['A9', 'Same setup. Measure DC volts from blue to brown.', 'About 3.3 V, from user reports']],
B: [
  ['B1', 'Open the speaker mic. Check continuity from each plug contact to each wire, and note the colors.', 'Four wires: speaker, ground, mic, PTT'],
  ['B2', 'Mic not in the radio. Measure ohms between the two sleeves, PTT released, then pressed.', 'OL, then near 0 Ω'],
  ['B3', 'Battery off the radio, mic plugged in. Measure ohms from the 2.5 mm sleeve wire to the outside of the antenna socket.', 'Under 1 Ω'],
  ['B4', 'Same setup, from the 3.5 mm sleeve wire.', 'Not 0 Ω. This is PTT, not ground'],
  ['B5', 'Dummy load and battery on. Set menu 2 LOW, menu 3 OFF, menu 4 OFF, menu 9 to 15. Radio on, PTT released. Black on the 2.5 mm sleeve wire, red on the 3.5 mm sleeve wire, DC volts.', 'About 3 to 5 V'],
  ['B6', 'Same setup, red on the 3.5 mm ring (mic) wire.', 'Unknown until measured'],
  ['B7', 'Hold SK2 to open the squelch. Start at low volume. Measure AC volts, then DC volts, from the 2.5 mm tip to its sleeve at low, normal and full volume.', 'Up to about 4 V AC, near 0 V DC']],
C: [
  ['C1', 'Baofeng: join the two sleeve wires through 1 kΩ.', 'Transmits, and stops the moment you open it'],
  ['C2', 'Only if C1 did nothing: the same through 100 Ω.', 'Transmits'],
  ['C3', 'Measure DC volts across the resistor while keyed.', 'Volts divided by ohms is the PTT current'],
  ['C4', 'Measure DC volts from the mic wire to the 2.5 mm sleeve while keyed.', 'The microphone supply voltage'],
  ['C5', 'AT-778UV: channel menu 13 back to ON, channel menu 3 at LO. Join brown/white to brown through 1 kΩ.', 'Transmits, and stops the moment you open it'],
  ['C6', 'Measure DC volts from green to blue/white while keyed.', 'The microphone supply voltage']],
D: [
  ['D1', 'Before fitting each transformer, measure ohms across each winding.', 'About 100 Ω each, and OL between windings'],
  ['D2', 'Nothing powered. Measure ohms from the top + rail to the top − rail.', 'Not close to 0 Ω'],
  ['D3', 'Nothing powered. Measure ohms from the top − rail to hole j51, the radio ground.', 'OL. This proves the isolation'],
  ['D4', 'Plug in USB. Measure DC volts across the top rails.', '3.2 to 3.4 V'],
  ['D5', 'Resistance mode, red on j50, black on j51.', 'OL. PTT is off by default'],
  ['D6', 'Move the GPIO10 and GPIO11 jumpers from the ESP32 to the top + rail, together, then one at a time. Watch j50 to j51.', 'OL again within a second each time. A stuck pin cannot hold PTT'],
  ['D7', 'Test firmware: key PTT with the heartbeat running.', 'A resistance reading instead of OL'],
  ['D8', 'Test firmware: enable without heartbeat, then heartbeat without enable.', 'OL both times'],
  ['D9', 'Test firmware: freeze the processor while keyed.', 'OL in under half a second'],
  ['D10', 'While keyed, press reset. Key again and pull the USB plug.', 'OL both times'],
  ['D11', 'Test firmware: play a 1 kHz tone at full level, then step the level down. Measure AC volts from j61 to j51.', 'About 0.020 V, then falling'],
  ['D12', 'Jumper j61 to j52 and play the tone again.', 'The firmware hears its own tone']],
E: [
  ['E1', 'Baofeng off. Connect only its speaker and ground wires. Radio on, squelch open, and set the receive gain in software.', 'Clean audio, no clipping'],
  ['E2', 'Add the mic wire, then PTT last. Dummy load, LOW, 15 second timeout. Key for 5 seconds.', 'Transmits, then stops'],
  ['E3', 'Freeze the processor while the radio is transmitting into the dummy load.', 'Transmit stops in under half a second'],
  ['E4', 'Transmit level at minimum in software. Send speech into the dummy load and raise it while listening on a second radio.', 'As loud as the radio’s own mic, not distorted'],
  ['E5', 'Repeat E1 to E4 with the AT-778UV cable and menu 16 at HAND.', 'The same results'],
  ['E6', 'Swap back to the Baofeng, changing only the cable and the software profile.', 'Levels are right with no adjustment']]
};
const tests = k => `<div class="table-wrap"><table class="stack tests"><thead><tr><th>Step</th><th>Do this</th><th>Expect</th><th>Your reading</th></tr></thead><tbody>${TESTS[k].map(t => `<tr><td class="id">${t[0]}</td><td>${esc(t[1])}</td><td>${esc(t[2])}</td><td><input type="text" id="m-${t[0]}" data-key="${t[0]}" aria-label="Reading for ${t[0]}" autocomplete="off"></td></tr>`).join('')}</tbody></table></div>`;

/* ---------- drawings ---------- */
const svg = (w, h, label, body) => `<div class="scroll"><svg viewBox="0 0 ${w} ${h}" style="min-width:${Math.round(w * .74)}px" role="img" aria-label="${esc(label)}" font-family="Archivo, Helvetica, Arial, sans-serif" font-size="13" fill="none" stroke="currentColor" stroke-width="1.5">${body}</svg></div>`;
const tx = (x, y, s, a = 'middle', o = '') => `<text x="${x}" y="${y}" text-anchor="${a}" fill="currentColor" stroke="none" ${o}>${esc(s)}</text>`;
const ln = (...p) => `<polyline points="${p.join(' ')}"/>`, dot = (x, y) => `<circle cx="${x}" cy="${y}" r="3" fill="currentColor"/>`;
const rH = (x, y, a, b, below) => `<rect x="${x}" y="${y - 7}" width="44" height="14"/>` + tx(x + 22, y + (below ? 24 : -26), a, 'middle', 'font-weight="600"') + tx(x + 22, y + (below ? 40 : -12), b);
const rV = (x, y, a, b, side = 1) => `<rect x="${x - 7}" y="${y}" width="14" height="40"/>` + tx(x + 13 * side, y + 16, a, side > 0 ? 'start' : 'end', 'font-weight="600"') + tx(x + 13 * side, y + 32, b, side > 0 ? 'start' : 'end');
const gnd = (x, y) => ln([x, y], [x, y + 8]) + ln([x - 9, y + 8], [x + 9, y + 8]) + ln([x - 5, y + 12], [x + 5, y + 12]) + ln([x - 2, y + 16], [x + 2, y + 16]);
const rg = (x, y) => ln([x, y], [x, y + 8]) + `<polygon points="${x - 9},${y + 8} ${x + 9},${y + 8} ${x},${y + 18}"/>`;
const cH = (x, y, a, b, plusLeft) => ln([x - 4, y - 11], [x - 4, y + 11]) + ln([x + 4, y - 11], [x + 4, y + 11]) + tx(x + (plusLeft ? -13 : 13), y + 17, '+') + tx(x, y - 30, a, 'middle', 'font-weight="600"') + tx(x, y - 16, b);
const cV = (x, y, a, b) => ln([x - 11, y], [x + 11, y]) + ln([x - 11, y + 8], [x + 11, y + 8]) + tx(x - 14, y - 4, '+') + tx(x + 17, y + 2, a, 'start', 'font-weight="600"') + tx(x + 17, y + 18, b, 'start');
const barrier = (x, h) => `<line x1="${x}" y1="14" x2="${x}" y2="${h - 8}" stroke="#1f6f5c" stroke-width="2" stroke-dasharray="7 6"/>`;
const pin = (x, y, s, r) => `<rect x="${x}" y="${y - 14}" width="${r}" height="28" fill="#f6f5f2"/>` + tx(x + r / 2, y + 5, s, 'middle', 'font-weight="600"');

const ptt = (() => { let s = barrier(690, 330) + tx(682, 24, 'Asterism side', 'end') + tx(700, 24, 'Radio side', 'start');
  s += pin(10, 60, 'GPIO10, PTT enable', 150) + ln([160, 60], [470, 60]) + dot(250, 60) + ln([250, 60], [250, 76]) + rV(250, 76, 'R5', '10 kΩ') + gnd(250, 116) + rH(470, 60, 'R4', '330 Ω') + ln([514, 60], [640, 60], [640, 92]);
  s += `<polygon points="629,92 651,92 640,112"/>` + ln([629, 112], [651, 112]) + ln([640, 112], [640, 140], [560, 140], [560, 185]) + tx(662, 128, 'U1', 'start', 'font-weight="600"') + ln([640, 80], [590, 80], [590, 84]) + dot(640, 80) + rV(590, 84, 'R10', '1 kΩ', -1) + ln([590, 124], [640, 124]) + dot(640, 124);
  s += `<g stroke="#8a5a12"><polyline points="660,98 716,98"/><polygon points="716,94 724,98 716,102" fill="#8a5a12"/></g>`;
  s += ln([748, 80], [748, 124]) + ln([748, 92], [772, 78], [772, 60], [830, 60]) + ln([748, 112], [772, 126], [772, 150], [830, 150]) + `<polygon points="764,117 772,126 760,125" fill="currentColor"/>` + tx(790, 106, 'U1 HCPL-817', 'start', 'font-weight="600"') + pin(830, 60, 'PTT', 90) + pin(830, 150, 'Radio ground', 110);
  s += pin(10, 215, 'GPIO11, heartbeat', 150) + ln([160, 215], [176, 215]) + rH(176, 215, 'R1', '220 Ω') + ln([220, 215], [262, 215]) + cH(266, 215, 'C1', '10 µF', 1) + ln([270, 215], [340, 215]) + dot(312, 215);
  s += ln([312, 215], [312, 238]) + ln([301, 238], [323, 238]) + `<polygon points="301,258 323,258 312,238"/>` + ln([312, 258], [312, 278]) + gnd(312, 278) + tx(296, 254, 'D1', 'end', 'font-weight="600"');
  s += `<polygon points="340,204 340,226 360,215"/>` + ln([360, 204], [360, 226]) + tx(350, 194, 'D2', 'middle', 'font-weight="600"') + ln([360, 215], [470, 215]) + dot(390, 215) + dot(442, 215) + ln([390, 215], [390, 244]) + cV(390, 244, 'C2', '') + ln([390, 252], [390, 278]) + gnd(390, 278) + tx(379, 268, '10 µF', 'end');
  s += ln([442, 215], [442, 234]) + rV(442, 234, 'R2', '20 kΩ') + gnd(442, 278) + ln([442, 274], [442, 278]) + rH(470, 215, 'R3', '4.7 kΩ') + ln([514, 215], [540, 215]);
  s += ln([540, 196], [540, 234]) + ln([540, 206], [560, 190], [560, 185]) + ln([540, 224], [560, 240], [560, 278]) + `<polygon points="551,232 560,240 548,240" fill="currentColor"/>` + gnd(560, 278) + tx(570, 212, 'Q1', 'start', 'font-weight="600"') + tx(570, 228, '2N3904', 'start');
  return svg(950, 330, 'PTT circuit: a steady heartbeat from GPIO11 and a high level on GPIO10 are both needed to light the optocoupler, which joins the radio’s PTT contact to its ground.', s); })();
const coil = (x, y, d) => `<path d="M${x},${y} ${[0, 1, 2, 3].map(() => `a7,7 0 0 ${d} 0,14`).join(' ')}"/>`;
const xf = (y, n) => coil(560, y, 1) + coil(600, y, 0) + ln([576, y], [576, y + 56]) + ln([584, y], [584, y + 56]) + tx(580, y - 12, n, 'middle', 'font-weight="600"');
const audio = (() => { let s = `<line x1="580" y1="14" x2="580" y2="36" stroke="#1f6f5c" stroke-width="2" stroke-dasharray="7 6"/><line x1="580" y1="140" x2="580" y2="182" stroke="#1f6f5c" stroke-width="2" stroke-dasharray="7 6"/><line x1="580" y1="292" x2="580" y2="322" stroke="#1f6f5c" stroke-width="2" stroke-dasharray="7 6"/>` + tx(570, 24, 'Asterism side', 'end') + tx(592, 24, 'Radio side', 'start');
  s += `<rect x="10" y="50" width="130" height="230" fill="#f6f5f2"/>` + tx(75, 150, 'Codec board', 'middle', 'font-weight="600"') + tx(75, 168, 'SGTL5000') + tx(75, 186, 'sets both levels') + tx(132, 89, 'Line in', 'end') + tx(132, 235, 'Line out', 'end');
  s += ln([140, 85], [300, 85], [300, 60], [560, 60]) + dot(460, 60) + ln([460, 60], [460, 68]) + rV(460, 68, 'R7', '330 Ω', -1) + ln([460, 108], [460, 116]) + gnd(460, 116) + ln([560, 116], [460, 116]) + dot(460, 116) + xf(60, 'T1');
  s += ln([600, 60], [660, 60]) + rH(660, 60, 'R6', '1 kΩ', 1) + ln([704, 60], [776, 60]) + cH(780, 60, 'C3', '10 µF', 0) + ln([784, 60], [840, 60]) + pin(840, 60, 'Radio audio', 100) + ln([600, 116], [840, 116]) + pin(840, 116, 'Radio ground', 100);
  s += ln([140, 230], [300, 230], [300, 212], [400, 212]) + rH(400, 212, 'R8', '10 kΩ') + ln([444, 212], [560, 212]) + ln([560, 268], [480, 268]) + gnd(480, 268) + xf(212, 'T2');
  s += ln([600, 212], [776, 212]) + dot(680, 212) + ln([680, 212], [680, 220]) + rV(680, 220, 'R9', '220 Ω') + ln([680, 260], [680, 268]) + dot(680, 268) + cH(780, 212, 'C4', '10 µF', 0) + ln([784, 212], [840, 212]) + pin(840, 212, 'Radio mic', 100) + ln([600, 268], [840, 268]) + pin(840, 268, 'Radio ground', 100);
  return svg(950, 330, 'Audio circuit: receive audio passes a capacitor, a resistor, transformer T1 and a second resistor into the codec. Transmit audio passes a resistor, transformer T2 and a capacitor to the radio’s microphone input.', s); })();
const overview = (() => { const bx = (x, y, w, h, a, b) => `<rect x="${x}" y="${y}" width="${w}" height="${h}" fill="#f6f5f2"/>` + tx(x + w / 2, y + h / 2 - 2, a, 'middle', 'font-weight="600" font-size="14"') + tx(x + w / 2, y + h / 2 + 16, b); const ar = (x1, x2, y, s, c = 'currentColor') => { const d = x2 > x1 ? 1 : -1; return `<g stroke="${c}"><line x1="${x1}" y1="${y}" x2="${x2 - 8 * d}" y2="${y}"/><polygon points="${x2 - 9 * d},${y - 5} ${x2},${y} ${x2 - 9 * d},${y + 5}" fill="${c}"/></g>` + tx((x1 + x2) / 2, y - 8, s); };
  return svg(950, 260, 'Block diagram: the ESP32-S3 talks to a codec. Audio crosses the isolation line through two transformers and PTT crosses through an optocoupler driven by a heartbeat circuit. One cable per radio.', barrier(565, 260) + tx(557, 24, 'Asterism side', 'end') + tx(575, 24, 'Radio side', 'start') + bx(10, 50, 140, 180, 'ESP32-S3', 'runs Asterism') + bx(260, 50, 120, 90, 'Codec', 'SGTL5000') + ar(150, 260, 80, 'digital audio') + ar(260, 150, 118, 'digital audio') + bx(505, 40, 120, 48, 'T2', 'transformer') + bx(505, 100, 120, 48, 'T1', 'transformer') + ar(380, 505, 64, 'transmit') + ar(505, 380, 124, 'receive') + bx(260, 175, 120, 60, 'Heartbeat', 'watchdog') + ar(150, 260, 190, 'heartbeat', '#8a5a12') + ar(150, 260, 222, 'enable', '#8a5a12') + bx(505, 180, 120, 50, 'Optocoupler', 'HCPL-817') + ar(380, 505, 205, 'both present', '#8a5a12') + ar(625, 740, 64, 'mic') + ar(740, 625, 124, 'speaker') + ar(625, 740, 205, 'PTT', '#8a5a12') + bx(740, 50, 90, 180, 'Cable', 'one per radio') + bx(860, 50, 80, 180, 'Radio', 'either one') + ln([830, 140], [860, 140])); })();

// hole-by-hole map, seen from above, row 1 at the left
const map = (from, to, D, names) => { const X = r => 40 + (r - from + 1) * D, order = ['T+', 'T-', '', 'j', 'i', 'h', 'g', 'f', '', 'e', 'd', 'c', 'b', 'a', '', 'B-', 'B+'], Y = c => 40 + order.indexOf(c) * (names ? 28 : D) + (order.indexOf(c) > 8 ? 4 : 0), inside = h => +h.replace(/^\D+/, '') >= from;
  const at = h => { const c = /^[TB]/.test(h) ? h.slice(0, 2) : h[0]; return [X(+h.slice(c.length)), Y(c)]; }; let s = '';
  for (let r = from; r <= to; r++) for (const c of order) if (c && !(c.length > 1 && r > 62)) s += `<rect x="${X(r) - 1.6}" y="${Y(c) - 1.6}" width="3.2" height="3.2" fill="#7c8694" stroke="none"/>`;
  for (const c of order) if (c) s += tx(34, Y(c) + 4, c.replace('-', '−'), 'middle', 'font-size="12"'); for (let r = from; r <= to; r++) if (names ? r % 2 === 0 : r === 1 || r === 63 || r % 5 === 0) s += tx(X(r), 22, r, 'middle', 'font-size="12"');
  const col = {power: '#b03022', gnd: '#15191f', digital: '#2b6cb0', ptt: '#b06a0c', audio: '#1f6f5c', rgnd: '#7a5a3a'};
  const bodyBox = (x1, y1, x2, y2, f, t, c = '#15191f') => `<rect x="${x1}" y="${y1}" width="${x2 - x1}" height="${y2 - y1}" fill="${f}" stroke="${c}" stroke-width="1" fill-opacity=".9"/>` + (t ? tx((x1 + x2) / 2, (y1 + y2) / 2 + 4, t, 'middle', 'font-size="12" font-weight="600"') : '');
  let wires = '', parts = '';
  for (const p of B.parts) { if (names && ['esp', 'codec'].includes(p.kind)) continue; const h = Object.values(p.pins).map(at), xs = h.map(q => q[0]), ys = h.map(q => q[1]);
    if (p.kind === 'esp') parts += bodyBox(X(1) - 9, Y('h') - 8, X(24) + 2, Y('a') + 8, '#dedbd4', 'ESP32-S3-DevKitC-1, USB at this end');
    else if (p.kind === 'codec') parts += bodyBox(X(27) - 8, Y('g') - 8, X(40) + 8, Y('c') + 8, '#cfe0d9', 'Codec board');
    else if (p.kind === 'xfmr' || p.kind === 'opto') parts += bodyBox(Math.min(...xs) - (p.kind === 'opto' ? .4 : 1.6) * D, p.kind === 'opto' ? Y('f') + 5 : Y('g') + 5, Math.max(...xs) + (p.kind === 'opto' ? .4 : 1.6) * D, p.kind === 'opto' ? Y('e') - 5 : Y('d') - 5, '#f6f5f2', p.id);
    else if (p.kind === 'cable') for (const n in p.pins) { const q = at(p.pins[n]); wires += `<circle cx="${q[0]}" cy="${q[1]}" r="6" fill="#f6f5f2" stroke="#8a5a12"/>` + (names ? tx(q[0], q[1] - 11, {PTT: 'PTT', GND: 'gnd', RX: 'audio', MIC: 'mic'}[n]) : ''); }
    else if (p.kind === 'trim') parts += bodyBox(xs[0] - .42 * D, ys[0] - .42 * D, xs[2] + .42 * D, ys[0] + .42 * D, '#c9dbea', p.id); else if (p.kind === 'npn') parts += bodyBox(xs[0] - .42 * D, ys[0] - .42 * D, xs[2] + .42 * D, ys[0] + .42 * D, '#dedbd4', p.id);
    else { const [a, b] = h, w = names ? 19 : 7; parts += `<line x1="${a[0]}" y1="${a[1]}" x2="${b[0]}" y2="${b[1]}" stroke="#15191f" stroke-width="${w}" stroke-linecap="round"/><line x1="${a[0]}" y1="${a[1]}" x2="${b[0]}" y2="${b[1]}" stroke="${{res: '#d8c08e', dio: '#d98a5b', cap: '#aebccb'}[p.kind]}" stroke-width="${w - 2}" stroke-linecap="round"/>` + (names ? tx((a[0] + b[0]) / 2, (a[1] + b[1]) / 2 + 5, p.id, 'middle', 'font-weight="600"') : ''); } }
  B.wires.forEach((w, i) => { if (!inside(w[0]) && !inside(w[1])) return; const a = at(w[0]), b = at(w[1]); const n = i + 1, far = Math.hypot(a[0] - b[0], a[1] - b[1]) > 60, bend = far ? 14 + (i % 5) * 6 : 0; wires += `<path d="M${a} Q${(a[0] + b[0]) / 2},${(a[1] + b[1]) / 2 - bend} ${b}" stroke="${col[w[2]]}" stroke-width="1.8"/><circle cx="${a[0]}" cy="${a[1]}" r="2.6" fill="${col[w[2]]}" stroke="none"/><circle cx="${b[0]}" cy="${b[1]}" r="2.6" fill="${col[w[2]]}" stroke="none"/>`; });
  if (names) { const num = (h, i) => { if (!inside(h)) return ''; const q = at(h), up = h[0] === 'T' || h[0] === 'j' ? -9 : 0; return `<circle cx="${q[0] + 9}" cy="${q[1] + up}" r="9" fill="#15191f" stroke="none"/><text x="${q[0] + 9}" y="${q[1] + up + 4.5}" text-anchor="middle" fill="#f6f5f2" stroke="none" font-size="12" font-weight="600">${i + 1}</text>`; }; B.wires.forEach((w, i) => { if (inside(w[0]) || inside(w[1])) wires += num(w[0], i) + num(w[1], i); }); }
  const W = 40 + (to - from + 2) * D, H = Y('B+') + 26;
  return svg(W, H, names ? 'Close-up of rows ' + from + ' to ' + to + ' with every part and wire labeled.' : 'Breadboard map from above with every part and jumper.', `<clipPath id="m${from}"><rect x="42" y="0" width="${W}" height="${H}"/></clipPath>` + s + `<g clip-path="url(#m${from})">` + parts + wires + '</g>'); };

const shown = h => h.replace(/^([TB])([+-])(\d+)$/, (m, a, b, c) => `${a === 'T' ? 'top' : 'bottom'} ${b === '+' ? '+' : '−'} rail, by row ${c}`);
const wireRows = B.wires.map((w, i) => `<tr><td class="id">${i + 1}</td><td>${shown(w[0])}</td><td>${shown(w[1])}</td><td>${esc(w[3])}${w[4] ? '<span class="sub">Bare resistor lead, no jumper needed</span>' : ''}</td></tr>`).join('');
const pn = {plus: 'plus', minus: 'minus', K: 'band', A: 'plain end', E: 'E', B: 'B', C: 'C', w: 'middle', p1: '', p2: '', s1: '', s2: ''};
const partHoles = p => p.kind === 'opto' ? 'Pin 1 (dot) e50, pin 2 e51, pin 3 f51, pin 4 f50' : Object.entries(p.pins).sort((a, b) => (b[0] === 'K') - (a[0] === 'K')).map(([k, h]) => { const n = p.kind === 'dio' || p.kind === 'cap' || p.kind === 'npn' || k === 'w' ? pn[k] : ''; return (n ? n + ' ' : '') + shown(h); }).join('; ');
const compRows = B.parts.filter(p => p.value).map(p => `<tr><td class="id">${p.id}</td><td>${p.value}</td><td>${partHoles(p)}</td><td>${p.use}</td></tr>`).join('');

const viewer = (id, alt, note, extra = '') => `<figure class="wide"><div class="stage" data-model="${id}" data-alt="${esc(alt)}"><img src="${id}.jpg" alt="${esc(alt)}" width="1400" height="865"></div><div class="views" data-for="${id}">${extra}</div><figcaption>${note}</figcaption></figure>`;
const fig = (d, c) => `<figure class="wide drawing">${d}<figcaption>${c}</figcaption></figure>`;

const html = `<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Radio interface build kit</title>
<meta name="claude:search" content="A build guide for a breadboard that connects an ESP32-S3 to a Baofeng and an AnyTone ham radio with isolated audio and PTT. It has turnable 3D models, circuit drawings, a hole-by-hole wiring map, a priced parts list with links, and a step-by-step test guide with boxes for multimeter readings. Stone-colored Cygnus Strategy document layout.">
<link rel="preconnect" href="https://fonts.googleapis.com"><link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Archivo:wght@400;500;600;700&family=Source+Serif+4:ital,opsz,wght@0,8..60,400;0,8..60,600;1,8..60,400&display=swap">
<style>${css}
/* This page: wide figures, 3D stages, drawings, reading fields. */
body{overflow-x:clip;font-variant-numeric:lining-nums}
th,.meta dt,.label,.doc-type{text-transform:none;letter-spacing:0;font-size:.88rem}
.title-block h1{font-size:clamp(2.1rem,5vw,3.2rem);max-width:none;overflow-wrap:break-word}
.wide{width:min(1160px,100vw - 2*var(--gutter));margin:1.75rem 0;margin-left:50%;transform:translateX(-50%)}
figcaption{color:var(--slate);font-size:1rem;margin-top:.6rem;max-width:72ch}
.stage{position:relative;aspect-ratio:1400/865;background:var(--stone-deep);border-top:1px solid var(--ink);border-bottom:1px solid var(--ink);overflow:hidden}
.stage img,.stage canvas{position:absolute;inset:0;width:100%;height:100%;object-fit:cover;display:block}
.stage canvas{touch-action:pan-y;cursor:grab}
.tags{position:absolute;inset:0;pointer-events:none}.tags span{position:absolute;left:0;top:0;background:var(--paper);border:1px solid var(--rule);border-radius:2px;padding:2px 7px;font:600 14px/1.35 var(--display);white-space:nowrap}
.tags .small{padding:0 2px;border:0}.drawing+h3,.doc-section h3{margin-bottom:.8rem}
.views{display:flex;flex-wrap:wrap;gap:8px;margin-top:10px}.views:empty{display:none}
button{font:600 1rem/1.2 var(--display);min-height:44px;padding:8px 14px;border:1px solid var(--ink);border-radius:2px;background:transparent;color:var(--ink);cursor:pointer}
button:hover{background:var(--paper)}button[aria-pressed=true]{background:var(--ink);color:var(--paper)}
.scroll{overflow-x:auto}.drawing svg{display:block;width:100%;height:auto;background:var(--paper);border:1px solid var(--rule)}
.sub{display:block;color:var(--slate);font-size:.95rem}.num{font-family:var(--display);white-space:nowrap}.id{font-family:var(--display);font-weight:600;white-space:nowrap}
.have{display:inline-flex;align-items:center;gap:8px;min-height:44px;font:500 1rem var(--display);white-space:nowrap}.have input{width:22px;height:22px;accent-color:var(--verdigris)}
tr.owned td{color:var(--slate)}
input[type=text]{width:100%;min-width:9rem;min-height:44px;font:500 16px var(--display);padding:8px 10px;border:1px solid var(--slate-soft);border-radius:2px;background:var(--paper);color:var(--ink)}
.tests td:nth-child(2){min-width:16rem}.tests td:nth-child(3){min-width:9rem}
.figures{max-width:none}.toc{display:flex;gap:4px 22px;overflow-x:auto;padding:12px 0;border-bottom:1px solid var(--rule);font:500 1rem var(--display)}.toc a{flex:none;padding:12px 0;min-height:48px}
.savebar{display:flex;flex-wrap:wrap;gap:12px;align-items:center;margin:0 0 1.5rem}.savebar p{margin:0;color:var(--slate);font-size:1rem}
.sw{display:inline-block;width:14px;height:14px;border-radius:2px;margin-right:8px;vertical-align:-1px;border:1px solid var(--rule)}
section h3{scroll-margin-top:16px}.doc-footer p{color:var(--stone-deep)}
@media(max-width:600px){.tags span{font-size:13px;padding:1px 5px}.stage{aspect-ratio:5/4}
.stack thead{display:none}.stack tr{display:grid;padding-block:12px;border-bottom:1px solid var(--rule)}.stack td{display:grid;grid-template-columns:6.5rem minmax(0,1fr);gap:.75rem;border:0;padding:4px 0;min-width:0!important}.stack td::before{content:attr(data-l);font:600 .9rem/1.6 var(--display);color:var(--slate)}.stack td>*{grid-column:2}}
</style></head><body>
<header class="masthead"><div class="wrap"><span class="wordmark" role="img" aria-label="Cygnus Strategy">${logo}</span><span class="doc-type">Build guide</span></div></header>
<main><div class="wrap">
<section class="title-block"><h1>Radio interface build kit</h1>
<p class="standfirst">A proof of concept that connects Asterism, an AllStarLink node on an ESP32-S3, to two very different radios with one interface: the Baofeng UV-5RM Plus handheld and the AnyTone AT-778UV mobile. The pinouts still have to be confirmed on real radios.</p>
<dl class="meta"><div><dt>Parts</dt><dd>${money(total)} before shipping and tax</dd></div><div><dt>Status</dt><dd>Designed and simulated. Not built yet</dd></div><div><dt>Prices checked</dt><dd>December 22, 2026</dd></div></dl></section>
${viewer('build', 'The breadboard build: ESP32-S3 board on the left, codec board in the middle, heartbeat circuit, optocoupler and two audio transformers on the right.', 'Drag to turn it. Everything to the right of the optocoupler and above the center groove belongs to the radio, and no wire joins the two sides.')}
<nav class="toc" aria-label="Sections"><a href="#order">Order of work</a><a href="#connectors">Connectors</a><a href="#circuit">Circuit</a><a href="#parts">Parts</a><a href="#wiring">Wiring</a><a href="#tests">Tests</a><a href="#board">Circuit board</a><a href="#review">Open questions</a></nav>

<section class="doc-section" id="order" style="border-top:0"><h2>Measure first, then buy the rest</h2><p class="lede">The parts split into two orders, so a surprise in the measurements costs little.</p>
<ol class="sequence">
<li><div><div class="step-head"><span class="step-name">Buy the first order</span><span class="step-when">${money(first)}</span></div><p>The speaker mic, transformers, resistors and pins. You also need a spare Ethernet cable to cut.</p></div></li>
<li><div><div class="step-head"><span class="step-name">Measure both radios</span><span class="step-when">Tests A, B and C</span></div><p>Only test C transmits. This page has a box for each reading.</p></div></li>
<li><div><div class="step-head"><span class="step-name">Correct the design, then buy the second order</span><span class="step-when">${money(second)}</span></div><p>The readings confirm the pinouts, the audio levels and the PTT current.</p></div></li>
<li><div><div class="step-head"><span class="step-name">Build it and test it with no radio attached</span><span class="step-when">Test D</span></div><p>Steps D7 to D12 need a small test firmware, which is not written yet.</p></div></li>
<li><div><div class="step-head"><span class="step-name">Connect a radio</span><span class="step-when">Test E</span></div><p>Only after the watchdog has passed every step of test D.</p></div></li></ol>
<div class="scope caution"><span class="label">Every transmit test</span><p>Only a licensed operator keys the radio, into a dummy load, at the lowest power, for about 5 seconds at a time. Use a load rated above the radio’s highest setting, which is 25 W on the AT-778UV.</p></div></section>

<section class="doc-section" id="connectors"><h2>What each contact does</h2><p class="lede">From the AT-778UV manual, Kenwood’s service manual and a traced UV-5R. Tests A to C confirm it on the real radios.</p>
${viewer('sockets', 'The AT-778UV microphone socket seen from the front with pins 8 to 1 from left to right, and the Baofeng two-pin plug with its six contacts named.', 'The socket is drawn contacts up and clip slot down. AnyTone numbers it from 8 on the left to 1 on the right, the reverse of a network socket.')}
<div class="table-wrap"><table class="stack"><thead><tr><th>Interface signal</th><th>AT-778UV cable</th><th>Baofeng cable</th></tr></thead><tbody>
<tr><td><strong>Radio audio</strong></td><td>Pin 5, blue wire, menu 16 at HAND</td><td>2.5 mm tip</td></tr><tr><td><strong>Radio mic</strong></td><td>Pin 3, green wire</td><td>3.5 mm ring</td></tr><tr><td><strong>PTT</strong></td><td>Pin 2, brown/white wire</td><td>3.5 mm sleeve</td></tr><tr><td><strong>Radio ground</strong></td><td>Pins 1 and 4, brown and blue/white wires</td><td>2.5 mm sleeve</td></tr></tbody></table></div>
<div class="scope caution"><span class="label">Tape off the orange wire</span><p>On the AT-778UV cable it carries +5 V. Insulate it, orange/white and green/white separately. Wire colors assume a standard T568B cable, and step A1 checks that.</p></div>
<p>On the Baofeng, the outer contact of the larger plug is PTT. Touching it to ground transmits, and so can a plug that is not pushed fully in.</p></section>

<section class="doc-section" id="circuit"><h2>How it works</h2><p class="lede">One interface serves both radios. Each radio gets its own cable, and a saved profile sets its audio levels.</p>
${fig(overview, 'The dashed line is the isolation. Audio crosses it as magnetism and PTT as light, so no current can flow between the node and a radio.')}
<h3>One piece of hardware, set up in software</h3>
<ul class="ruled"><li><span class="item-name">Four signals cover both radios</span><span class="item-gloss">Radio audio, radio mic, PTT and radio ground. Another analog radio should work if its PTT closes to ground and its levels are in range.</span></li>
<li><span class="item-name">No trimmers to adjust</span><span class="item-gloss">Fixed resistors cap the levels at safe values, and the codec sets the exact level. Changing radios means changing the cable and the profile.</span></li>
<li><span class="item-name">Squelch comes from the audio</span><span class="item-gloss">Neither radio’s connector offers a known squelch signal, so Asterism detects speech in software. The circuit board can leave room for a second optocoupler for radios that do.</span></li></ul>
<h3>PTT needs a live heartbeat</h3>
<p>The firmware must do two things to transmit: hold one pin high, and keep switching another on and off from its audio loop. A capacitor blocks a pin that stops switching, whichever way it stuck.</p>
${fig(ptt, 'In simulation PTT releases about 0.05 seconds after the heartbeat stops, and within 0.25 seconds with every part at its worst tolerance. The heartbeat must come from the audio loop, because a hardware timer would keep running after a crash.')}
<ul class="ruled"><li><span class="item-name">Chosen over the 200-second one-shot in issue 35</span><span class="item-gloss">This reacts to a crash far sooner, with cheaper parts. It does not limit a transmission while the firmware is healthy. Asterism’s own timeout does that, with the radio’s timeout setting behind it.</span></li>
<li><span class="item-name">The pins</span><span class="item-gloss">GPIO10 and GPIO11 are not boot-mode pins, and Espressif’s datasheet shows them only dipping low at power-up, so they cannot key the radio then.</span></li></ul>
<h3>Audio passes through a transformer each way</h3>
${fig(audio, 'By calculation, the Baofeng’s full 4 V output reaches the codec as about 0.86 V, inside its 1 V limit. The mic input gets at most about 20 mV. The measurements may change R6 to R9.')}
<h3>Why these two boards</h3>
<ul class="ruled"><li><span class="item-name">SGTL5000 codec board, $9.80</span><span class="item-gloss">It has line-level input and output, sets both levels in software, runs at Asterism’s 8 kHz, and carries its own capacitors and pull-ups. It needs a new driver. The WM8960 breakout from the original plan is discontinued at SparkFun, and a stocked ES8388 board costs $16.99.</span></li>
<li><span class="item-name">ESP32-S3-DevKitC-1 N16R8, $10.99</span><span class="item-gloss">It matches Asterism’s generic release build, though that build has not yet run on this board. All nine signals sit on one side of it.</span></li></ul></section>

<section class="doc-section" id="parts"><h2>Parts: ${money(total)} for both radios</h2><p class="lede">The lowest prices we could confirm at the sellers’ own pages, grouped to keep the number of shipments down. Tick what you already have. Links are for convenience, and nobody is paid for them.</p>
<h3>First order, ${money(first)}</h3><div class="table-wrap"><table class="stack parts"><thead><tr><th>Part</th><th>Qty</th><th>Cost</th><th>Seller</th><th>Yours</th></tr></thead><tbody>${partRows(1)}</tbody></table></div>
<h3>Second order, after measuring, ${money(second)}</h3><div class="table-wrap"><table class="stack parts"><thead><tr><th>Part</th><th>Qty</th><th>Cost</th><th>Seller</th><th>Yours</th></tr></thead><tbody>${partRows(2)}</tbody></table></div>
<dl class="figures"><div><dt>Left to buy, before shipping and tax</dt><dd id="left">${money(total)}</dd></div></dl>
<ul class="ruled"><li><span class="item-name">Shipping is extra</span><span class="item-gloss">None of the four sellers states a rate before checkout. We could not open Amazon, eBay or DigiKey to compare.</span></li>
<li><span class="item-name">You also need</span><span class="item-gloss">A soldering iron, a USB-C cable, a spare Ethernet cable and an adapter from each radio’s antenna connector to your dummy load.</span></li>
<li><span class="item-name">Compared with ready-made</span><span class="item-gloss">A Digirig Lite with both radio cables is $113.85. It needs a USB host, has no isolation of its own, and lists no transmit timeout, so the watchdog would still have to be built.</span></li></ul></section>

<section class="doc-section" id="wiring"><h2>Wiring, hole by hole</h2><p class="lede">A script compared this layout with the circuit: every connection is present, nothing is shorted, and only the optocoupler and transformers cross the isolation.</p>
${fig(map(1, 63, 15), 'Seen from above, row 1 at the left. Wires: red 3.3 V, black ground, blue digital audio, orange PTT, brown radio ground. The codec’s two soldered audio wires, to a54 and a58, are not drawn.')}${fig(map(41, 63, 40, 1), 'Rows 41 to 63 enlarged. Black circles are the wire numbers in the list below. Capacitor and diode directions are in the parts list.')}
<h3>Place the parts</h3><p>Solder pins to the codec board first, plus three wires about 80 mm long on its line-in left, line-out left and ground pads. The ESP32 board goes in rows 1 to 22 with USB at row 1 and its 3V3 pin in row 22. The codec goes in rows 27 to 40, with its GND corner pin in c27.</p>
<div class="table-wrap"><table class="stack"><thead><tr><th>Part</th><th>Value</th><th>Holes</th><th>Job</th></tr></thead><tbody>${compRows}<tr><td class="id">Codec</td><td>Line in, left</td><td>a54</td><td>Receive audio from T1</td></tr><tr><td class="id">Codec</td><td>Line out, left</td><td>a58</td><td>Transmit audio to R8</td></tr><tr><td class="id">Codec</td><td>Audio ground</td><td>top − rail, by row 43</td><td>Shared ground</td></tr></tbody></table></div>
<h3>Add the wires</h3><div class="table-wrap"><table class="stack"><thead><tr><th>Wire</th><th>From</th><th>To</th><th>Purpose</th></tr></thead><tbody>${wireRows}</tbody></table></div>
<div class="scope caution"><span class="label">Check when the parts arrive</span><p>The transformer seller does not publish the pin spacing. If the pins do not reach the holes shown, bend them or solder on short leads. Some copies of the ESP32 board are 2.5 mm wider. They still fit, and column j stays free for the wires.</p></div></section>

<section class="doc-section" id="tests"><h2>Step-by-step tests</h2><p class="lede">Do them in order and stop at any surprise.</p>
<div class="savebar"><button type="button" id="copy">Copy all readings</button><p id="saved" role="status">Readings stay in this browser. Nothing is sent anywhere.</p></div>
<ul class="checklist"><li>Measure ohms and continuity only with the radio off and unplugged.</li><li>For volts, keep the red lead in the meter’s volt socket. Never measure volts in a current setting.</li><li>Keep the cut wires apart. The +5 V wire sits next to two others.</li><li>Never connect either contact of the AT-778UV’s speaker jack to ground.</li></ul>
<h3>Test A: AT-778UV, no transmitting</h3><p>Use an Ethernet cable with one end cut off and the wires spread out.</p>${tests('A')}
<p>If A8 shows no audio, stop there. The external speaker jack is the fallback, and it needs its own measurements.</p>
<h3>Test B: Baofeng, no transmitting</h3><p>Plug and unplug only with the radio off. Push the plug fully in.</p>${tests('B')}
<h3>Test C: PTT, these steps transmit</h3><p>Dummy load on. Set each radio’s own transmit timeout to its shortest time. Listen first, on a frequency you are licensed to use.</p>${tests('C')}
<h3>Test D: the build, no radio attached</h3><p>No radio is connected for any of these. D7 to D12 wait for the test firmware.</p>${tests('D')}
<h3>Test E: one radio at a time</h3><p>Start only when every step of test D has passed.</p>${tests('E')}</section>

<section class="doc-section" id="board"><h2>Later: a circuit board that reuses the parts</h2><p class="lede">A concept only. The real layout gets drawn in KiCad once the breadboard works.</p>
${viewer('board', 'Concept of a carrier board with the ESP32-S3 and codec boards in sockets, transformers and optocoupler on the isolation line, and one radio port.', 'The two boards unplug from the breadboard and drop into sockets here. Every other part has through-hole leads you can solder by hand, so paying for assembly should not be needed.')}
<p>JLCPCB advertises bare boards from $2.00 for five, plus shipping. The exact price depends on the final size.</p>
<h3>Proposed radio port</h3><p>If the port copies the AT-778UV’s own socket, an ordinary straight-through Ethernet patch cable becomes that radio’s cable. The Baofeng cable is then its cut speaker mic lead with a network plug fitted.</p>
<div class="scope caution"><span class="label">It would not be a network port</span><p>Some network equipment sends power down its cables. The port needs a clear label, and a protection part is worth considering.</p></div></section>

<section class="doc-section" id="review"><h2>What we would like checked</h2><p class="lede">These are the weak points we know about. Corrections and measurements from other owners of these radios are welcome.</p>
<ul class="ruled"><li><span class="item-name">Pinouts and levels are unconfirmed</span><span class="item-gloss">No UV-5RM Plus or AT-778UV schematic was found. Receive audio on the AT-778UV’s mic socket comes from user reports, not the manual.</span></li>
<li><span class="item-name">Radio energy could get into the wiring</span><span class="item-gloss">Owners of other interfaces report PTT sticking when the antenna is close. The circuit board should have room for small filter capacitors and a ferrite on the cable.</span></li>
<li><span class="item-name">One failed part can still hold PTT</span><span class="item-gloss">A short inside the optocoupler, or inside Q1 or C1 while the enable pin is high, defeats the watchdog. The radio’s own timeout is the last line of defense, so it must be set.</span></li>
<li><span class="item-name">The codec clock crosses jumper wires</span><span class="item-gloss">It runs at about 8 MHz. If audio is noisy or absent, shorten that wire first.</span></li>
<li><span class="item-name">Firmware is still to come</span><span class="item-gloss">The codec driver, the heartbeat, the per-radio profiles and the bench test firmware are not written.</span></li></ul></section>
</div></main>
<footer class="doc-footer"><div class="wrap"><div class="foot-grid"><div><span class="wordmark" role="img" aria-label="Cygnus Strategy">${logo}</span><p>Prepared by Cygnus Strategy for the Asterism project.</p></div>
<div><h2>Sources</h2><p><a href="https://www.rigpix.com/anytone/at778uv_manual.pdf" target="_blank" rel="noopener">AT-778UV manual, page 10</a></p><p><a href="https://baofeng.s3.amazonaws.com/Baofeng_UV-5RM_PLUS_K5PLUS_User_Manual_20250427.pdf" target="_blank" rel="noopener">UV-5RM Plus manual</a></p><p><a href="https://manuals.repeater-builder.com/Kenwood/tk/TK-3173/TK-3173_B51-8781-00.pdf" target="_blank" rel="noopener">Kenwood TK-3173 schematic</a></p></div>
<div><h2>More sources</h2><p><a href="https://uuki.kapsi.fi/dl/uv5r_spkmic.pdf" target="_blank" rel="noopener">UV-5R speaker mic drawing</a></p><p><a href="https://www.pjrc.com/store/teensy3_audio.html" target="_blank" rel="noopener">Codec board pinout</a></p><p><a href="https://github.com/pid1/asterism/issues/33" target="_blank" rel="noopener">Asterism issue 33</a></p></div></div></div></footer>
<script src="https://cdnjs.cloudflare.com/ajax/libs/three.js/r128/three.min.js"></script><script src="build.js"></script><script src="scene.js"></script><script src="page.js"></script>
</body></html>`;
fs.writeFileSync(path.join(__dirname, 'page/index.html'), html); console.log(money(first), money(second), money(total), html.length);
