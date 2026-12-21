/* Turns the still renders into 3D models and saves readings and ticks. */
{
  const $ = (q, r = document) => [...r.querySelectorAll(q)];
  for (const t of $('table.stack')) { const h = $('th', t).map(x => x.textContent); for (const r of $('tbody tr', t)) [...r.cells].forEach((c, i) => { c.dataset.l = h[i]; if (c.childNodes.length > 1 || !c.firstElementChild) { const s = document.createElement('div'); s.append(...c.childNodes); c.append(s); } }); }

  const start = host => {
    const id = host.dataset.model, bar = document.querySelector(`.views[data-for="${id}"]`), img = host.querySelector('img'); let v;
    try { v = viewer(host, id); } catch (e) { return; } // the still picture stays
    img.remove();
    const add = (text, fn, pressed) => { const b = document.createElement('button'); b.type = 'button'; b.textContent = text; if (pressed !== undefined) b.setAttribute('aria-pressed', pressed); b.onclick = () => fn(b); bar.append(b); return b; };
    const vs = v.views.map((n, i) => add(n, b => { v.go(n); vs.forEach(x => x.setAttribute('aria-pressed', x === b)); }, i === 0));
    if (id === 'board') add('Lift the boards off', b => { const on = b.getAttribute('aria-pressed') !== 'true'; b.setAttribute('aria-pressed', on); v.lift(on); }, false);
    add('Labels', b => { const on = b.getAttribute('aria-pressed') !== 'true'; b.setAttribute('aria-pressed', on); v.labels(on); }, true);
    add('Zoom in', () => v.zoom(.82)); add('Zoom out', () => v.zoom(1.22));
  };
  if (window.THREE) { const io = new IntersectionObserver(es => es.forEach(e => { if (e.isIntersecting) { io.unobserve(e.target); start(e.target); } }), {rootMargin: '400px'}); $('.stage').forEach(s => io.observe(s)); }

  const fields = $('[data-key]'), note = document.getElementById('saved'), left = document.getElementById('left');
  const val = f => f.type === 'checkbox' ? f.checked : f.value.trim();
  const put = (f, v) => { if (f.type === 'checkbox') f.checked = v === true; else f.value = v == null ? '' : String(v); };
  const total = () => { let c = 0; for (const r of $('tr[data-part]')) { const own = r.querySelector('input').checked; r.classList.toggle('owned', own); if (!own) c += Math.round(r.dataset.cost * 100); } left.textContent = '$' + (c / 100).toFixed(2); };
  const KEY = 'radio-kit-readings'; let local = {}, col = null; try { local = JSON.parse(localStorage.getItem(KEY)) || {}; } catch (e) {}
  for (const f of fields) if (f.dataset.key in local) put(f, local[f.dataset.key]);
  total();
  const dirty = new Set(), busy = new Set(), timers = {};
  const save = async f => { const k = f.dataset.key, v = val(f); if (!col) return; if (busy.has(k)) { dirty.add(k); return; } busy.add(k); dirty.delete(k); note.textContent = 'Saving.';
    try { await col.doc(k).set({value: v}); note.textContent = 'Saved with this page.'; } catch (e) { note.textContent = 'Saved in this browser only. The page could not save it.'; }
    busy.delete(k); if (dirty.has(k)) save(f); };
  for (const f of fields) f.addEventListener(f.type === 'checkbox' ? 'change' : 'input', () => { const k = f.dataset.key; local[k] = val(f); dirty.add(k); try { localStorage.setItem(KEY, JSON.stringify(local)); if (!col) note.textContent = 'Saved in this browser only.'; } catch (e) {} total(); clearTimeout(timers[k]); timers[k] = setTimeout(() => save(f), f.type === 'checkbox' ? 0 : 700); });
  (async () => { let db = null; try { db = window.claude && await window.claude.use('db'); } catch (e) {} if (!db) { note.textContent = 'Readings are saved in this browser only. Use Copy to send them.'; return; }
    col = db.collection('readings'); let first = true; const by = Object.fromEntries(fields.map(f => [f.dataset.key, f]));
    col.onSnapshot(s => { const seen = new Set(); s.docs.forEach(d => { const f = by[d.id]; if (!f) return; seen.add(d.id); if (dirty.has(d.id) || busy.has(d.id) || document.activeElement === f && f.type !== 'checkbox') return; put(f, d.data().value); local[d.id] = val(f); }); total();
      if (first && !(s.metadata && s.metadata.fromCache)) { first = false; note.textContent = 'Readings are saved with this page, so Claude can read them.'; for (const f of fields) if (!seen.has(f.dataset.key) && val(f)) save(f); } }, () => { note.textContent = 'Readings are saved in this browser only. Use Copy to send them.'; }); })();
  document.getElementById('copy').onclick = async e => { const b = e.currentTarget, t = fields.filter(f => f.type === 'text' && val(f)).map(f => f.dataset.key + ': ' + val(f)).join('\n'); try { await navigator.clipboard.writeText(t || 'No readings yet'); b.textContent = t ? 'Copied' : 'Nothing to copy yet'; } catch (x) { b.textContent = 'Copy was blocked'; } setTimeout(() => b.textContent = 'Copy all readings', 1800); };
}
