# Same simulation as particles.tr, written as idiomatic (mutable) Python.
from dataclasses import dataclass

@dataclass
class P:
    x: float
    y: float
    vx: float
    vy: float

def step(p, dt):
    p.vy = p.vy - 9.8 * dt
    p.x = p.x + p.vx * dt
    p.y = p.y + p.vy * dt

ps = [P(0.0, 100.0, float(i % 10), 0.0) for i in range(1000)]
for t in range(300):
    for p in ps:
        step(p, 0.01)
sx = 0.0
for p in ps:
    sx = sx + p.x + p.y
print(sx)
