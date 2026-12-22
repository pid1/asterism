"""Time-step simulation of the PTT heartbeat circuit, with worst-case corners.

GPIO11 -Rs- C1 -X; D1 GND->X; D2 X->Y; C2 and R2 Y->GND; R3 Y->base;
GPIO10 -R4- LED -Q1- GND, R10 (r11 here) across the LED. "Released" means the optocoupler can sink
less than `sink` amps at the highest current transfer ratio the part allows (600 %).
Diodes and the base are exponential. Idealised: no temperature, layout or RF effects.
Run: python3 sim_watchdog.py
"""
import itertools, math

def idio(v, i_s, nvt): return i_s * (math.exp(min(v / nvt, 60)) - 1)

def solve(f, lo, hi, n=40):
    for _ in range(n):
        m = (lo + hi) / 2
        if f(m) > 0: lo = m
        else: hi = m
    return (lo + hi) / 2

def run(c1=10e-6, c2=10e-6, r1=220, r2=47e3, r3=4700, r4=330, r10=None, r11=None, beta=150, v=3.3, tick=.02,
        stop='low', keyed=.6, after=1.0, pattern=None, ctr=6.0, sink=50e-6, dt=2e-4, vbe_is=1e-14):
    D = lambda x: idio(x, 2.5e-9, .0453)                    # 1N4148
    # base network: current drawn from Y as a table over Vy
    def base(y):
        if y <= 0: return 0, 0
        vb = solve(lambda b: (y - b) / r3 - idio(b, vbe_is / beta, .0259) - (b / r10 if r10 else 0), 0, min(y, .9))
        return (y - vb) / r3, beta * idio(vb, vbe_is / beta, .0259)
    N = 700; tab = [base(i * 3.5 / N) for i in range(N + 2)]
    def led(ic):                                            # LED current for a collector current
        vl = solve(lambda q: min(ic, max(0, (v - q - .1) / r4)) - idio(q, 1e-17, .036) - (q / r11 if r11 else 0), 0, 1.5)
        return idio(vl, 1e-17, .036)
    vc = y = t = 0.; on = off = None; low = 9; last = 0.
    while t < keyed + after:
        if pattern: g = v if pattern(t) else 0.
        elif t < keyed: g = v if int(t / tick) % 2 == 0 else 0.
        else: g = v if stop == 'high' else 0.
        x = solve(lambda q: (g - vc - q) / r1 - D(q - y) + D(-q), -1.2, 3.6, 26)
        i = (g - vc - x) / r1
        k = min(max(y, 0) / 3.5 * N, N); j = int(k); fr = k - j
        ib = tab[j][0] * (1 - fr) + tab[j + 1][0] * fr; ic = tab[j][1] * (1 - fr) + tab[j + 1][1] * fr
        vc += i * dt / c1; y = max(0, y + (D(x - y) - ib - y / r2) * dt / c2)
        il = led(ic) if ic > 1e-7 else 0
        if il * ctr > sink: last = t; on = on if on is not None else t
        if keyed * .5 < t < keyed: low = min(low, il)
        t += dt
    return on, low, max(0, last - keyed)

CORNERS = list(itertools.product((8e-6, 12e-6), (8e-6, 12e-6), (60, 300), (3.1, 3.4), ('low', 'high')))

def job(a):
    k, c = a
    if c == 'nominal': return run(**k)
    if c == 'step': return run(pattern=lambda t: t > .3, keyed=.3, after=1.2, **k)
    a, b, be, vv, st = c
    return run(c1=a, c2=b, beta=be, v=vv, stop=st, **k)

BUILD = dict(r2=20e3, r11=1e3)
OPTIONS = {'first design (replaced)': dict(r2=47e3), 'this build': BUILD}

if __name__ == '__main__':
    import multiprocessing as mp, sys
    opts = OPTIONS if len(sys.argv) < 2 else eval(sys.argv[1])
    cases = ['nominal', 'step'] + CORNERS
    with mp.Pool(max(1, mp.cpu_count() - 2)) as p: out = p.map(job, [(k, c) for k in opts.values() for c in cases], chunksize=1)
    for n, name in enumerate(opts):
        r = out[n * len(cases):(n + 1) * len(cases)]; w = r[2:]
        print(f'{name:26s} LED {r[0][1]*1e3:.1f} mA (worst {min(x[1] for x in w)*1e3:.1f}), release {r[0][2]:.2f} s (worst {max(x[2] for x in w):.2f}), one stuck-high step {r[1][2]:.2f} s')
