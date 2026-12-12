// Toss a handful of Mac keys around the viewport. Stop animating once they settle.
const bored = document.querySelector('#bored');
const original = bored.innerHTML;
let clearKeys;

function scatter() {
  const { Engine, Bodies, Body, Composite } = Matter;
  const engine = Engine.create({ enableSleeping: true });
  const width = document.documentElement.clientWidth;
  const height = innerHeight;
  const size = Math.min(54, width / 8);
  const colors = ['#ffae81', '#a9c9ff', '#d1bcfe', '#adedd1', '#fff3b1', '#fafafa'];
  const reduced = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const wall = (x, y, w, h) => Bodies.rectangle(x, y, w, h, { isStatic: true });
  Composite.add(engine.world, [
    wall(width / 2, height + 50, width, 100),
    wall(-50, height / 2, 100, height * 3),
    wall(width + 50, height / 2, 100, height * 3),
  ]);
  let frame;
  const keys = [...'⌘⇧⌥⌫↵G↹⌃ERB↖'].map((symbol, i) => {
    const x = width / 2 + (i % 6 - 2.5) * size * 1.2;
    const y = reduced ? height - (Math.floor(i / 6) + .6) * size : -size * (1 + i / 2);
    const body = Bodies.rectangle(x, y, size, size, {
      restitution: .65, chamfer: { radius: 8 }, isSleeping: reduced,
    });
    if (!reduced) {
      Body.setAngularVelocity(body, Math.random() * .25 - .125);
      Body.setVelocity(body, { x: Math.random() * 14 - 7, y: 2 });
    }
    Composite.add(engine.world, body);
    const key = document.createElement('div');
    key.className = 'key';
    key.setAttribute('aria-hidden', 'true');
    key.textContent = symbol;
    Object.assign(key.style, {
      width: size + 'px', lineHeight: size + 'px', fontSize: size * .48 + 'px',
      background: colors[i % colors.length], borderRadius: size * .22 + 'px',
    });
    document.body.append(key);
    key.onpointerdown = e => {
      key.setPointerCapture(e.pointerId);
      Body.setStatic(body, true);
      key.onpointermove = event => {
        const x = Math.max(size / 2, Math.min(width - size / 2, event.clientX));
        const y = Math.max(size / 2, Math.min(height - size / 2, event.clientY));
        Body.setPosition(body, { x, y });
        draw(body, key);
      };
    };
    key.onlostpointercapture = () => {
      key.onpointermove = null;
      Body.setStatic(body, false);
      if (reduced) return;
      Matter.Sleeping.set(body, false);
      Body.setVelocity(body, { x: Math.random() * 10 - 5, y: -14 });
      if (!frame) frame = requestAnimationFrame(tick);
    };
    return { body, key };
  });

  function draw(body, key) {
    const x = body.position.x - size / 2;
    const y = body.position.y - size / 2;
    key.style.transform = 'translate(' + x + 'px,' + y + 'px) rotate(' + body.angle + 'rad)';
  }
  let last = performance.now();
  function tick(now) {
    if (!reduced) Engine.update(engine, Math.min(16.67, now - last));
    last = now;
    for (const { body, key } of keys) draw(body, key);
    const moving = keys.some(({ body }) => !body.isSleeping && !body.isStatic);
    frame = !reduced && moving ? requestAnimationFrame(tick) : null;
  }
  frame = requestAnimationFrame(tick);
  bored.textContent = 'Clear keys ×';
  bored.setAttribute('aria-label', 'Clear keys');
  bored.setAttribute('aria-pressed', 'true');
  return () => {
    cancelAnimationFrame(frame);
    for (const { key } of keys) key.remove();
    bored.innerHTML = original;
    bored.setAttribute('aria-label', 'I’m bored');
    bored.setAttribute('aria-pressed', 'false');
    clearKeys = null;
  };
}

bored.onclick = () => {
  if (clearKeys) clearKeys();
  else clearKeys = scatter();
};
window.addEventListener('resize', () => clearKeys?.());
document.addEventListener('keydown', e => { if (e.key === 'Escape') clearKeys?.(); });
